//! Bank patterns made with an LLM: the add-a-bank flow (sender mails, anonymized preview, generate,
//! validate over the mailbox, save) and the pattern list with its share/disable/delete actions. Cookie sessions
//! only. Mail comes through `Fetch` (tests use a canned mailbox) and the LLM through `llm` (tests use a fake HTTP
//! server). Nothing leaves un-anonymized: `generate` re-reads and re-anonymizes the chosen mails itself and
//! refuses unless the residual is zero; the client never supplies the text that is sent.
use super::{OkOut, bank_import::my_source, llm as llm_routes, ok};
use crate::{
    AppState,
    bank_import::{
        Fetch, Imap, MAX_SENDER_MAILS,
        store::{holder_names, name_words, user_map},
    },
    db::as_user,
    error::{ApiJson, ApiPath, AppError},
    llm::{self, MAX_SAMPLE_BYTES, MAX_SAMPLES},
    money, secrets,
    session::{AuthUser, SessionUser},
    state::fmt_local,
};
use axum::{Json, extract::State};
use bank_mail::{
    MailError,
    anonymize::{Map, anonymize_report},
    parse::{self, Outcome},
    pattern::{
        self, Pattern, claimable, claimable_own, classify_layers, classify_with, domain_matches,
        is_host, template_id,
    },
};
use secrecy::SecretString;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap, HashSet};
use time::Duration;
use time::{Date, OffsetDateTime};
use utoipa::ToSchema;
use uuid::Uuid;

pub(crate) mod review_ignore;

/// A pattern is saved only when it reads at least this share of the mails it claims.
const MIN_COVERAGE_PCT: usize = 90;
/// How far back a sender's mails are listed and validated.
const LOOKBACK_DAYS: i64 = 180;
const MAX_WORDS: usize = 20;

// ---- shared pieces ---------------------------------------------------------------------------------

fn check_domain(d: &str) -> Result<String, AppError> {
    let d = d.trim().to_ascii_lowercase();
    // 40: the length `account_map.bank` allows, so every pattern bank can be mapped to an account
    let ip = d
        .rsplit('.')
        .next()
        .is_some_and(|t| t.bytes().all(|b| b.is_ascii_digit()));
    if d.len() <= 40 && !ip && is_host(&d) && claimable_own(&d).is_ok() {
        Ok(d)
    } else {
        Err(AppError::Validation("invalid_domain"))
    }
}

fn mail_err(e: MailError) -> AppError {
    match e {
        MailError::Auth => AppError::Conflict("auth_failed"),
        _ => AppError::BadGateway("mail_unavailable"),
    }
}

/// The user's mailbox login; the password is wiped when the value drops.
async fn mailbox(st: &AppState, u: &AuthUser) -> Result<(String, SecretString), AppError> {
    let src = my_source(&mut *as_user(&st.pool, u.id).await?).await?;
    Ok((src.address, mailbox_password(st, u.id).await?))
}

async fn mailbox_password(st: &AppState, owner: Uuid) -> Result<SecretString, AppError> {
    let raw = secrets::get(st, Some(owner), "imap_password")
        .await?
        .ok_or(AppError::Conflict("no_password"))?;
    let pw = SecretString::from(
        std::str::from_utf8(&raw)
            .map_err(|_| AppError::Internal)?
            .to_owned(),
    );
    Ok(pw)
}

fn since() -> Date {
    OffsetDateTime::now_utc().date() - Duration::days(LOOKBACK_DAYS)
}

fn msgids(ids: &[String]) -> Result<Vec<u64>, AppError> {
    if ids.is_empty() || ids.len() > MAX_SAMPLES {
        return Err(AppError::Validation("invalid_samples"));
    }
    ids.iter()
        .map(|i| i.parse().map_err(|_| AppError::Validation("bad_request")))
        .collect()
}

/// The words the user marked join the anonymizer map (as names), next to their own addresses.
fn flow_map(mut map: Map, words: &[String]) -> Result<Map, AppError> {
    if words.len() > MAX_WORDS {
        return Err(AppError::Validation("invalid_words"));
    }
    for w in words {
        let w = w.trim();
        if w.is_empty() || w.chars().count() > 80 || w.chars().any(char::is_control) {
            return Err(AppError::Validation("invalid_words"));
        }
        map.names.push(w.to_owned());
    }
    Ok(map)
}

async fn real_map(st: &AppState, u: &AuthUser, words: &[String]) -> Result<Map, AppError> {
    flow_map(user_map(&mut *as_user(&st.pool, u.id).await?).await?, words)
}

/// The anonymizer's fake digits are derived from this seed: with a public one the provider could enumerate
/// real last-4 digits and amounts back from the fakes. It is a per-user secret (kind `anonymize_seed`, sealed like
/// every credential), created on first use and the same ever after, so the preview equals what is sent.
async fn anon_seed(st: &AppState, user: Uuid) -> Result<[u8; 32], AppError> {
    const KIND: &str = "anonymize_seed";
    let read =
        |b: &[u8]| -> Result<[u8; 32], AppError> { b.try_into().map_err(|_| AppError::Internal) };
    if let Some(b) = secrets::get(st, Some(user), KIND).await? {
        return read(&b);
    }
    let mut tx = as_user(&st.pool, user).await?;
    // two first calls at once must agree: the loser finds the winner's seed after the lock
    sqlx::query!(
        "SELECT pg_advisory_xact_lock(hashtext($1))",
        format!("{KIND}{user}")
    )
    .execute(&mut *tx)
    .await?;
    if let Some(b) = secrets::get(st, Some(user), KIND).await? {
        return read(&b);
    }
    let mut b = zeroize::Zeroizing::new([0u8; 32]);
    getrandom::fill(&mut b[..]).map_err(|_| AppError::Internal)?;
    secrets::put_in(&mut tx, &st.keys, Some(user), KIND, &b[..]).await?;
    tx.commit().await?;
    read(&b[..])
}

/// `real_map` plus the user's secret seed: what anonymizing a sample needs.
async fn anon_map(st: &AppState, u: &AuthUser, words: &[String]) -> Result<Map, AppError> {
    let mut m = real_map(st, u, words).await?;
    m.secret = Some(anon_seed(st, u.id).await?);
    Ok(m)
}

fn parse_pattern(v: Value) -> Result<Pattern, AppError> {
    let p: Pattern =
        serde_json::from_value(v).map_err(|_| AppError::Validation("pattern_invalid"))?;
    if p.exact_subject.is_some() {
        return Err(AppError::Validation("pattern_invalid"));
    }
    if check_domain(&p.domain)? != p.domain {
        return Err(AppError::Validation("invalid_domain"));
    }
    Ok(p)
}

fn trunc_bytes(mut s: String, n: usize) -> String {
    if s.len() > n {
        let mut i = n;
        while !s.is_char_boundary(i) {
            i -= 1;
        }
        s.truncate(i);
    }
    s
}

// ---- sender mails ----------------------------------------------------------------------------------

#[derive(Serialize, ToSchema)]
pub struct SenderMailOut {
    /// Gmail message id as text (it does not fit a JSON number).
    pub msgid: String,
    pub date: String,
    pub subject: String,
}

pub async fn sender_mails_with<F: Fetch>(
    st: &AppState,
    u: &AuthUser,
    domain: &str,
    fetch: &F,
) -> Result<Vec<SenderMailOut>, AppError> {
    let domain = check_domain(domain)?;
    if !st.probe_allowed(u.id, "pattern_list") {
        return Err(AppError::TooManyAttempts);
    }
    let (address, pw) = mailbox(st, u).await?;
    let list = fetch
        .sender_list(&address, &pw, &domain, since())
        .await
        .map_err(mail_err)?;
    Ok(list
        .into_iter()
        .map(|m| SenderMailOut {
            msgid: m.msgid.to_string(),
            date: fmt_local(m.internal_date, &u.timezone),
            subject: m.subject,
        })
        .collect())
}

/// Subject and date of the newest mails of one sender (header only), to pick the samples from.
#[utoipa::path(get, path = "/bank-import/senders/{domain}/mails", params(("domain" = String, Path)), responses((status = 200, body = Vec<SenderMailOut>)))]
pub async fn sender_mails(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiPath(domain): ApiPath<String>,
) -> Result<Json<Vec<SenderMailOut>>, AppError> {
    Ok(Json(sender_mails_with(&st, &u, &domain, &Imap).await?))
}

/// "Not personal" holds for a candidate unless it overlaps the holder's name: that one is never cleared. It only
/// concerns capitalised phrases; digits, e-mails and URLs are scrubbed whatever the user says.
fn clears(holder: &[String], keep: &[String], c: &str) -> bool {
    // lowercase, accents and ñ folded: the same equivalence the anonymizer matches names with
    let fold = |s: &str| -> String {
        s.chars()
            .flat_map(char::to_lowercase)
            .map(|ch| match ch {
                'á' | 'à' | 'â' | 'ä' | 'ã' => 'a',
                'é' | 'è' | 'ê' | 'ë' => 'e',
                'í' | 'ì' | 'î' | 'ï' => 'i',
                'ó' | 'ò' | 'ô' | 'ö' | 'õ' => 'o',
                'ú' | 'ù' | 'û' | 'ü' => 'u',
                'ñ' => 'n',
                _ => ch,
            })
            .collect()
    };
    let words: Vec<String> = holder
        .iter()
        .flat_map(|n| name_words(n))
        .map(fold)
        .collect();
    keep.iter().any(|k| k == c)
        && !fold(c)
            .split(|ch: char| !ch.is_alphabetic())
            .any(|t| words.iter().any(|w| w == t))
}

/// Whitespace-separated words with the sentence punctuation trimmed, so an e-mail or a number stays one word.
fn words_of(t: &str) -> impl Iterator<Item = &str> {
    t.split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()))
        .filter(|w| !w.is_empty())
}

// ---- anonymize preview and generate ------------------------------------------------------------------

#[derive(Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SamplesIn {
    pub domain: String,
    /// 1 to 3 mails of one type from that sender.
    pub msgids: Vec<String>,
    /// Extra words to replace (names, merchants the user marked).
    #[serde(default)]
    pub words: Vec<String>,
    /// Candidate words the user confirmed are not personal: they stay in the text and stop blocking it.
    #[serde(default)]
    pub not_personal: Vec<String>,
}

#[derive(Serialize, ToSchema)]
pub struct SampleOut {
    pub msgid: String,
    /// What the provider would receive.
    pub text: String,
    /// 4-digit runs left that are not a year, amount, date or time.
    pub digit_runs: usize,
    /// Capitalised phrases the anonymizer could not judge: mark them as words or the sample is refused.
    pub candidates: Vec<String>,
    /// Words of `text` that are not in the original mail, i.e. the fake values the anonymizer put in: to highlight.
    pub replaced: Vec<String>,
}

#[derive(Serialize, ToSchema)]
pub struct AnonOut {
    pub samples: Vec<SampleOut>,
    /// No residual in any sample: sending is allowed.
    pub clean: bool,
    /// Who would receive the text: `anthropic` | `openai` | `compatible`; none = `llm_not_configured`.
    pub provider: Option<String>,
}

async fn anonymized<F: Fetch>(
    st: &AppState,
    u: &AuthUser,
    fetch: &F,
    b: &SamplesIn,
) -> Result<(String, Vec<SampleOut>), AppError> {
    let domain = check_domain(&b.domain)?;
    let ids = msgids(&b.msgids)?;
    let map = anon_map(st, u, &b.words).await?;
    flow_map(Map::default(), &b.not_personal)?; // same count and length limits as the hidden words
    let holder = holder_names(&mut *as_user(&st.pool, u.id).await?).await?;
    let (address, pw) = mailbox(st, u).await?;
    let mails = fetch
        .sender_mails(&address, &pw, &domain, since(), Some(&ids))
        .await
        .map_err(mail_err)?;
    drop(pw);
    let mut out = Vec::new();
    for id in &ids {
        let m = mails
            .iter()
            .find(|m| m.msgid == *id)
            .ok_or(AppError::NotFound)?;
        // Gmail's `from:` also matches display names and forwards: the sender itself must be the domain
        let orig = parse::decode(&m.raw)
            .ok()
            .filter(|d| domain_matches(&d.from_domain, &domain))
            .ok_or(AppError::Validation("invalid_samples"))?;
        let (anon, res) = anonymize_report(&m.raw, &map)
            .map_err(|_| AppError::Validation("unreadable_sample"))?;
        let d = parse::decode(&anon).map_err(|_| AppError::Validation("unreadable_sample"))?;
        let text = trunc_bytes(
            format!("Subject: {}\n\n{}", d.subject, d.text.trim()),
            MAX_SAMPLE_BYTES,
        );
        let original = format!("Subject: {}\n\n{}", orig.subject, orig.text);
        let seen: HashSet<&str> = words_of(&original).collect();
        let replaced: BTreeSet<String> = words_of(&text)
            .filter(|w| !seen.contains(w))
            .map(str::to_owned)
            .collect();
        out.push(SampleOut {
            msgid: id.to_string(),
            text,
            digit_runs: res.digit_runs,
            candidates: res
                .candidates
                .into_iter()
                .filter(|c| !clears(&holder, &b.not_personal, c))
                .collect(),
            replaced: replaced.into_iter().collect(),
        });
    }
    Ok((domain, out))
}

pub async fn anonymize_with<F: Fetch>(
    st: &AppState,
    u: &AuthUser,
    fetch: &F,
    b: SamplesIn,
) -> Result<AnonOut, AppError> {
    if !st.probe_allowed(u.id, "pattern_anon") {
        return Err(AppError::TooManyAttempts);
    }
    let (_, samples) = anonymized(st, u, fetch, &b).await?;
    let provider = match llm_routes::resolve(st, u.id).await {
        Ok(p) => Some(llm_routes::kind(&p).to_owned()),
        Err(AppError::Conflict(_)) => None,
        Err(e) => return Err(e),
    };
    Ok(AnonOut {
        clean: samples
            .iter()
            .all(|s| s.digit_runs == 0 && s.candidates.is_empty()),
        samples,
        provider,
    })
}

/// Reads the chosen mails and shows the anonymized text the provider would get; sends nothing.
#[utoipa::path(post, path = "/bank-import/patterns/anonymize", request_body = SamplesIn, responses((status = 200, body = AnonOut)))]
pub async fn anonymize(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiJson(b): ApiJson<SamplesIn>,
) -> Result<Json<AnonOut>, AppError> {
    Ok(Json(anonymize_with(&st, &u, &Imap, b).await?))
}

#[derive(Serialize, ToSchema)]
pub struct GenerateOut {
    /// The candidate pattern (see the schema in the assistant's prompt); validate it before saving.
    #[schema(value_type = Object)]
    pub pattern: Value,
    pub provider: String,
}

pub async fn generate_with<F: Fetch>(
    st: &AppState,
    u: &AuthUser,
    fetch: &F,
    b: SamplesIn,
) -> Result<GenerateOut, AppError> {
    if !st.probe_allowed(u.id, "pattern_generate") {
        return Err(AppError::TooManyAttempts);
    }
    let provider = llm_routes::resolve(st, u.id).await?;
    let (domain, samples) = anonymized(st, u, fetch, &b).await?;
    if samples
        .iter()
        .any(|s| s.digit_runs > 0 || !s.candidates.is_empty())
    {
        return Err(AppError::Validation("samples_not_anonymous"));
    }
    let texts: Vec<String> = samples.into_iter().map(|s| s.text).collect();
    let pat = llm::generate_pattern(&provider, &texts, &domain).await?;
    // the client's own addresses and marked words are known only here
    pattern::validate_own(&pat, &real_map(st, u, &b.words).await?)
        .map_err(|_| AppError::Validation("pattern_invalid"))?;
    Ok(GenerateOut {
        pattern: serde_json::to_value(&pat).map_err(|_| AppError::Internal)?,
        provider: llm_routes::kind(&provider).into(),
    })
}

/// Sends the anonymized samples to the user's provider and answers the pattern it proposes.
#[utoipa::path(post, path = "/bank-import/patterns/generate", request_body = SamplesIn, responses((status = 200, body = GenerateOut)))]
pub async fn generate(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiJson(b): ApiJson<SamplesIn>,
) -> Result<Json<GenerateOut>, AppError> {
    Ok(Json(generate_with(&st, &u, &Imap, b).await?))
}

// ---- validate over the mailbox and save ---------------------------------------------------------------

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PatternIn {
    #[schema(value_type = Object)]
    pub pattern: Value,
    /// Save only: the pattern this one regenerates (updated in place when the caller may; else a new one).
    pub replaces: Option<Uuid>,
    /// The words marked in the review step: the privacy check refuses a pattern containing one.
    #[serde(default)]
    pub words: Vec<String>,
}

#[derive(Serialize, ToSchema)]
pub struct CheckItem {
    pub msgid: String,
    pub date: String,
    pub subject: String,
    /// `read` | `ignored` | `failed` | `not_matched`.
    pub status: String,
    pub kind: Option<String>,
    pub amount: Option<String>,
    pub currency: Option<String>,
    pub merchant: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct CheckOut {
    /// Mails the pattern read (a movement, or an explicit "no money moves").
    pub read: usize,
    /// Mails it claims but could not read.
    pub failed: usize,
    pub not_matched: usize,
    /// `read / (read + failed)` in percent; 0 when nothing matched.
    pub coverage_pct: usize,
    pub can_save: bool,
    pub items: Vec<CheckItem>,
}

/// Runs one candidate over every mail of its sender (read-only fetch).
async fn check<F: Fetch>(
    st: &AppState,
    u: &AuthUser,
    fetch: &F,
    p: &Pattern,
    words: &[String],
) -> Result<CheckOut, AppError> {
    let map = real_map(st, u, words).await?;
    pattern::validate_own(p, &map).map_err(|_| AppError::Validation("pattern_invalid"))?;
    let (address, pw) = mailbox(st, u).await?;
    let mails = fetch
        .sender_mails(&address, &pw, &p.domain, since(), None)
        .await
        .map_err(mail_err)?;
    drop(pw);
    let (mut read, mut failed, mut not_matched) = (0, 0, 0);
    let mut items = Vec::new();
    for m in mails.iter().take(MAX_SENDER_MAILS) {
        // a mail a built-in template reads (or rejects) never reaches a pattern: not counted
        if !matches!(classify_layers(&m.raw, &[], &[]), Outcome::Unparsed { .. }) {
            continue;
        }
        let subject = parse::decode(&m.raw).map(|d| d.subject).unwrap_or_default();
        let mut item = CheckItem {
            msgid: m.msgid.to_string(),
            date: fmt_local(m.internal_date, &u.timezone),
            subject,
            status: String::new(),
            kind: None,
            amount: None,
            currency: None,
            merchant: None,
        };
        item.status = match classify_with(&m.raw, std::slice::from_ref(p)) {
            Outcome::Txn(t) => {
                read += 1;
                item.kind = Some(format!("{:?}", t.kind).to_lowercase());
                item.amount = Some(money::fmt(t.amount));
                item.currency = Some(t.currency.into());
                item.merchant = Some(t.merchant);
                "read"
            }
            Outcome::Ignored { .. } => {
                read += 1;
                "ignored"
            }
            Outcome::Error { .. } => {
                failed += 1;
                "failed"
            }
            Outcome::Unparsed { .. } => {
                not_matched += 1;
                "not_matched"
            }
        }
        .into();
        items.push(item);
    }
    let claimed = read + failed;
    Ok(CheckOut {
        read,
        failed,
        not_matched,
        coverage_pct: (read * 100).checked_div(claimed).unwrap_or(0),
        can_save: claimed > 0 && read * 100 >= MIN_COVERAGE_PCT * claimed,
        items,
    })
}

pub async fn validate_with<F: Fetch>(
    st: &AppState,
    u: &AuthUser,
    fetch: &F,
    b: PatternIn,
) -> Result<CheckOut, AppError> {
    if !st.probe_allowed(u.id, "pattern_validate") {
        return Err(AppError::TooManyAttempts);
    }
    check(st, u, fetch, &parse_pattern(b.pattern)?, &b.words).await
}

/// Counts what the candidate reads, fails on and does not match among the sender's mails.
#[utoipa::path(post, path = "/bank-import/patterns/validate", request_body = PatternIn, responses((status = 200, body = CheckOut)))]
pub async fn validate(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiJson(b): ApiJson<PatternIn>,
) -> Result<Json<CheckOut>, AppError> {
    Ok(Json(validate_with(&st, &u, &Imap, b).await?))
}

#[derive(Serialize, ToSchema)]
pub struct PatternOut {
    pub id: Uuid,
    /// The template id its mails carry (`ReviewItem.template`).
    pub template: String,
    pub domain: String,
    pub subject_regex: String,
    /// Present for a private ignore rule created from Review.
    pub exact_subject: Option<String>,
    /// `expense` | `income` | `refund` | `card_payment` | `internal_transfer` | `ignore`.
    pub kind: String,
    #[schema(value_type = Object)]
    pub pattern: Value,
    /// Applies to every user (an admin shared it, or an admin made it).
    pub shared: bool,
    pub disabled: bool,
    /// The caller switched it off for themselves only (`PUT .../mute`); a shared pattern can't be disabled otherwise.
    pub muted: bool,
    /// The caller made it.
    pub mine: bool,
    pub created_at: String,
    /// Who made it (e-mail); only an admin is told, to decide whether to share it.
    pub creator: Option<String>,
    /// Unread mails of this pattern flagged "formato cambió" and not dismissed.
    pub failing: i64,
}

struct Row {
    id: Uuid,
    pattern: Value,
    shared: bool,
    disabled: bool,
    muted: bool,
    mine: bool,
    created_at: OffsetDateTime,
    creator: Option<String>,
}

fn out(r: Row, tz: &str, failing: &HashMap<String, i64>) -> Result<PatternOut, AppError> {
    let p: Pattern = serde_json::from_value(r.pattern.clone()).map_err(|_| AppError::Internal)?;
    Ok(PatternOut {
        failing: failing.get(&template_id(&p)).copied().unwrap_or(0),
        template: template_id(&p),
        id: r.id,
        domain: p.domain,
        subject_regex: p.subject_regex,
        exact_subject: p.exact_subject,
        kind: serde_json::to_value(p.kind)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default(),
        pattern: r.pattern,
        shared: r.shared,
        disabled: r.disabled,
        muted: r.muted,
        mine: r.mine,
        created_at: fmt_local(r.created_at, tz),
        creator: r.creator,
    })
}

async fn failing(tx: &mut sqlx::PgConnection) -> Result<HashMap<String, i64>, AppError> {
    Ok(sqlx::query!(
        r#"SELECT template AS "template!", count(*) AS "n!" FROM inbound_message
           WHERE owner_id = pw_uid() AND outcome = 'error' AND reason = 'format_changed'
             AND dismissed_at IS NULL AND template IS NOT NULL GROUP BY template"#
    )
    .fetch_all(tx)
    .await?
    .into_iter()
    .map(|r| (r.template, r.n))
    .collect())
}

async fn one(st: &AppState, u: &AuthUser, id: Uuid) -> Result<PatternOut, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    let r = sqlx::query_as!(
        Row,
        r#"SELECT id, pattern, shared, disabled, coalesce(created_by = pw_uid(), false) AS "mine!", created_at,
                  EXISTS (SELECT 1 FROM bank_pattern_disabled d WHERE d.pattern_id = bank_pattern.id AND d.owner_id = pw_uid()) AS "muted!",
                  (SELECT email FROM app_user WHERE id = bank_pattern.created_by AND pw_is_admin()) AS creator
           FROM bank_pattern WHERE id = $1"#,
        id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;
    let f = failing(&mut tx).await?;
    out(r, &u.timezone, &f)
}

pub async fn save_with<F: Fetch>(
    st: &AppState,
    u: &AuthUser,
    fetch: &F,
    b: PatternIn,
) -> Result<PatternOut, AppError> {
    if !st.probe_allowed(u.id, "pattern_validate") {
        return Err(AppError::TooManyAttempts);
    }
    let p = parse_pattern(b.pattern)?;
    // The coverage is measured here, not taken from the client.
    if !check(st, u, fetch, &p, &b.words).await?.can_save {
        return Err(AppError::Validation("coverage_too_low"));
    }
    let json = serde_json::to_value(&p).map_err(|_| AppError::Internal)?;
    let mut tx = as_user(&st.pool, u.id).await?;
    let mut id = None;
    if let Some(old) = b.replaces {
        // in place when the caller may update it (own private one, or an admin); else a new pattern of their own
        let prev = sqlx::query_scalar!("SELECT pattern FROM bank_pattern WHERE id = $1", old)
            .fetch_optional(&mut *tx)
            .await?
            .and_then(|v| serde_json::from_value::<Pattern>(v).ok())
            .ok_or(AppError::NotFound)?;
        if prev.domain != p.domain {
            return Err(AppError::Validation("invalid_domain"));
        }
        if prev.exact_subject.is_some() {
            return Err(AppError::Validation("bank_pattern_private"));
        }
        // The mails the old pattern could not read are forgotten, so the next run reads them again with the new one.
        sqlx::query!(
            "DELETE FROM inbound_message WHERE owner_id = pw_uid() AND outcome = 'error'
             AND reason = 'format_changed' AND template = $1",
            template_id(&prev)
        )
        .execute(&mut *tx)
        .await?;
        id = sqlx::query_scalar!(
            "UPDATE bank_pattern SET pattern = $2, updated_at = now() WHERE id = $1 RETURNING id",
            old,
            json
        )
        .fetch_optional(&mut *tx)
        .await?;
    }
    let id = match id {
        Some(id) => id,
        None => {
            sqlx::query_scalar!(
                "INSERT INTO bank_pattern (domain, pattern, created_by, shared) VALUES ($1, $2, pw_uid(), $3) RETURNING id",
                p.domain,
                json,
                // a bank-domain pattern stays private: it reads mail only for its creator
                u.is_admin && claimable(&p.domain).is_ok()
            )
            .fetch_one(&mut *tx)
            .await?
        }
    };
    tx.commit().await?;
    one(st, u, id).await
}

/// Saves a candidate when it reads at least 90 % of the sender's mails. Private to the creator until an admin
/// shares it; an admin's own are shared at once.
#[utoipa::path(post, path = "/bank-import/patterns", request_body = PatternIn, responses((status = 200, body = PatternOut)))]
pub async fn save(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiJson(b): ApiJson<PatternIn>,
) -> Result<Json<PatternOut>, AppError> {
    Ok(Json(save_with(&st, &u, &Imap, b).await?))
}

// ---- list and actions --------------------------------------------------------------------------------

/// The patterns the caller sees: their own and the shared ones (an admin sees every one, to share them).
#[utoipa::path(get, path = "/bank-import/patterns", responses((status = 200, body = Vec<PatternOut>)))]
pub async fn list(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
) -> Result<Json<Vec<PatternOut>>, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    let rows = sqlx::query_as!(
        Row,
        r#"SELECT id, pattern, shared, disabled, coalesce(created_by = pw_uid(), false) AS "mine!", created_at,
                  EXISTS (SELECT 1 FROM bank_pattern_disabled d WHERE d.pattern_id = bank_pattern.id AND d.owner_id = pw_uid()) AS "muted!",
                  (SELECT email FROM app_user WHERE id = bank_pattern.created_by AND pw_is_admin()) AS creator
           FROM bank_pattern ORDER BY created_at, id"#
    )
    .fetch_all(&mut *tx)
    .await?;
    let f = failing(&mut tx).await?;
    Ok(Json(
        rows.into_iter()
            .map(|r| out(r, &u.timezone, &f))
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            // a shared row on a bank domain never applies (see active_patterns), so it is not offered either
            .filter(|p| p.mine || !p.shared || claimable(&p.domain).is_ok())
            .collect(),
    ))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PatternPatch {
    /// Admin only: apply to every user (or back to the creator only).
    pub shared: Option<bool>,
    pub disabled: Option<bool>,
}

/// A row the caller can see but not change is forbidden; one they cannot see is not found.
async fn denied(st: &AppState, u: &AuthUser, id: Uuid) -> AppError {
    match one(st, u, id).await {
        Ok(_) => AppError::Forbidden,
        Err(e) => e,
    }
}

#[utoipa::path(patch, path = "/bank-import/patterns/{id}", params(("id" = Uuid, Path)), request_body = PatternPatch, responses((status = 200, body = PatternOut)))]
pub async fn patch(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(b): ApiJson<PatternPatch>,
) -> Result<Json<PatternOut>, AppError> {
    if b.shared.is_some() && !u.is_admin {
        return Err(AppError::Forbidden);
    }
    let mut tx = as_user(&st.pool, u.id).await?;
    if b.shared == Some(true) {
        let row = sqlx::query!("SELECT domain, pattern ? 'exact_subject' AS \"exact!\" FROM bank_pattern WHERE id = $1", id)
            .fetch_optional(&mut *tx)
            .await?;
        let private = row.is_some_and(|r| r.exact || claimable(&r.domain).is_err());
        if private {
            return Err(AppError::Validation("bank_pattern_private"));
        }
    }
    let n = sqlx::query!(
        "UPDATE bank_pattern SET shared = coalesce($2, shared), disabled = coalesce($3, disabled), updated_at = now()
         WHERE id = $1",
        id,
        b.shared,
        b.disabled
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    tx.commit().await?;
    if n == 0 {
        return Err(denied(&st, &u, id).await);
    }
    Ok(Json(one(&st, &u, id).await?))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PatternMute {
    pub muted: bool,
}

/// Switches a pattern the caller can see off (or on) for themselves only; the shared row stays as it is.
#[utoipa::path(put, path = "/bank-import/patterns/{id}/mute", params(("id" = Uuid, Path)), request_body = PatternMute, responses((status = 200, body = PatternOut)))]
pub async fn mute(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(b): ApiJson<PatternMute>,
) -> Result<Json<PatternOut>, AppError> {
    one(&st, &u, id).await?; // not visible = not found
    let mut tx = as_user(&st.pool, u.id).await?;
    if b.muted {
        sqlx::query!(
            "INSERT INTO bank_pattern_disabled (owner_id, pattern_id) VALUES (pw_uid(), $1) ON CONFLICT DO NOTHING",
            id
        )
        .execute(&mut *tx)
        .await?;
    } else {
        sqlx::query!(
            "DELETE FROM bank_pattern_disabled WHERE owner_id = pw_uid() AND pattern_id = $1",
            id
        )
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(Json(one(&st, &u, id).await?))
}

#[utoipa::path(delete, path = "/bank-import/patterns/{id}", params(("id" = Uuid, Path)), responses((status = 200, body = OkOut)))]
pub async fn delete(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<OkOut>, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    let n = sqlx::query!("DELETE FROM bank_pattern WHERE id = $1", id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    tx.commit().await?;
    if n == 0 {
        return Err(denied(&st, &u, id).await);
    }
    Ok(ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        bank_import::{self, ONE_AT_A_TIME, RawMail, SenderMail, store},
        llm::tests::{chat_body, fake, pattern_json},
        testutil::{self, call, make_user},
    };
    use axum::http::{Method, StatusCode};
    use serde_json::json;
    use sqlx::PgPool;
    use std::{collections::HashSet, sync::Mutex, time::Duration as Wait};

    const DOMAIN: &str = "banco-ejemplo.test";
    const CANARY: &str = "sk-ant-canary-5d1e9f";

    /// A canned mailbox: every sender listing and fetch answers from the same mails.
    #[derive(Default)]
    struct Fake {
        mails: Mutex<Vec<(u64, Vec<u8>)>>,
        extra: Mutex<Vec<String>>,
        dismiss_on_review_read: Mutex<Option<(PgPool, Uuid)>>,
    }

    impl Fake {
        fn with(mails: Vec<(u64, Vec<u8>)>) -> Self {
            Fake {
                mails: Mutex::new(mails),
                ..Default::default()
            }
        }
        fn raw(&self) -> Vec<RawMail> {
            self.mails
                .lock()
                .unwrap()
                .iter()
                .map(|(msgid, raw)| RawMail {
                    msgid: *msgid,
                    internal_date: OffsetDateTime::now_utc(),
                    raw: raw.clone(),
                })
                .collect()
        }
    }

    impl Fetch for Fake {
        async fn fetch(
            &self,
            _: &str,
            _: &SecretString,
            _: Date,
            _: &HashSet<u64>,
            extra: &[String],
        ) -> Result<Vec<RawMail>, MailError> {
            *self.extra.lock().unwrap() = extra.to_vec();
            Ok(self.raw())
        }
        async fn sender_list(
            &self,
            _: &str,
            _: &SecretString,
            _: &str,
            _: Date,
        ) -> Result<Vec<SenderMail>, MailError> {
            Ok(self
                .raw()
                .into_iter()
                .map(|m| SenderMail {
                    msgid: m.msgid,
                    internal_date: m.internal_date,
                    subject: parse::decode(&m.raw).unwrap().subject,
                })
                .collect())
        }
        async fn sender_mails(
            &self,
            _: &str,
            _: &SecretString,
            _: &str,
            _: Date,
            only: Option<&[u64]>,
        ) -> Result<Vec<RawMail>, MailError> {
            Ok(self
                .raw()
                .into_iter()
                .filter(|m| only.is_none_or(|o| o.contains(&m.msgid)))
                .collect())
        }
        async fn count(&self, _: &str, _: &SecretString, _: Date) -> Result<usize, MailError> {
            Ok(0)
        }
        async fn one(
            &self,
            _: &str,
            _: &SecretString,
            _: u64,
        ) -> Result<Option<Vec<u8>>, MailError> {
            Ok(None)
        }

        async fn review_mails(
            &self,
            _: &str,
            _: &SecretString,
            ids: &[u64],
            with_body: bool,
        ) -> Result<HashMap<u64, Vec<u8>>, MailError> {
            let dismiss = self.dismiss_on_review_read.lock().unwrap().take();
            if let Some((pool, id)) = dismiss {
                sqlx::query("UPDATE inbound_message SET dismissed_at = now() WHERE id = $1")
                    .bind(id)
                    .execute(&pool)
                    .await
                    .unwrap();
            }
            Ok(self
                .mails
                .lock()
                .unwrap()
                .iter()
                .filter(|(id, _)| ids.contains(id))
                .map(|(id, raw)| {
                    let end = if with_body {
                        raw.len()
                    } else {
                        raw.windows(4)
                            .position(|x| x == b"\r\n\r\n")
                            .map_or(raw.len(), |i| i + 4)
                    };
                    (*id, raw[..end].to_vec())
                })
                .collect())
        }

        async fn others(
            &self,
            _: &str,
            _: &SecretString,
            _: Date,
        ) -> Result<Vec<(&'static str, usize)>, MailError> {
            Ok(vec![])
        }
    }

    fn mail(subject: &str, body: &str) -> Vec<u8> {
        mail_from(DOMAIN, subject, body)
    }
    fn mail_from(domain: &str, subject: &str, body: &str) -> Vec<u8> {
        // the address is assembled at run time so none sits in the source
        format!("From: Banco <avisos{}{domain}>\r\nSubject: {subject}\r\nDate: Mon, 10 Nov 2025 12:00:00 +0000\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{body}\r\n", '@').into_bytes()
    }
    fn good(n: u64) -> (u64, Vec<u8>) {
        (
            n,
            mail(
                "Compra aprobada",
                &format!("Monto: CRC {n}.50\r\nFecha: 10/11/2026\r\nComercio: Tienda Uno\r\n"),
            ),
        )
    }
    fn bad(n: u64) -> (u64, Vec<u8>) {
        (
            n,
            mail("Compra aprobada", "Texto sin ningun monto conocido"),
        )
    }
    fn pattern() -> Value {
        serde_json::from_str(&pattern_json()).unwrap()
    }

    struct Env {
        _turn: tokio::sync::MutexGuard<'static, ()>,
        su: PgPool,
        st: AppState,
        app: axum::Router,
        a: AuthUser,
        b: AuthUser,
        adm: AuthUser,
        ca: String,
        cb: String,
        cadm: String,
    }

    fn who(id: Uuid, email: &str, is_admin: bool) -> AuthUser {
        AuthUser {
            id,
            email: email.into(),
            is_admin,
            timezone: "America/Costa_Rica".into(),
            month_start_day: 1,
            session_id: None,
            scopes: vec![],
        }
    }

    async fn setup(pool: PgPool) -> Env {
        let turn = ONE_AT_A_TIME.lock().await;
        let st = testutil::state(pool.clone());
        let a = make_user(&st, "a@x.io", testutil::PW, false).await;
        let b = make_user(&st, "b@x.io", testutil::PW, false).await;
        let adm = make_user(&st, "adm@x.io", testutil::PW, true).await;
        let app = crate::app(st.clone(), "/nonexistent");
        let e = Env {
            _turn: turn,
            su: pool,
            ca: testutil::login(app.clone(), "a@x.io", testutil::PW).await,
            cb: testutil::login(app.clone(), "b@x.io", testutil::PW).await,
            cadm: testutil::login(app.clone(), "adm@x.io", testutil::PW).await,
            st,
            app,
            a: who(a, "a@x.io", false),
            b: who(b, "b@x.io", false),
            adm: who(adm, "adm@x.io", true),
        };
        for (c, addr) in [
            (&e.ca, "ma@x.io"),
            (&e.cb, "mb@x.io"),
            (&e.cadm, "madm@x.io"),
        ] {
            let (s, _) = e
                .req(
                    c,
                    Method::PUT,
                    "/api/bank-import/source",
                    Some(json!({"address": addr, "password": "abcd efgh ijkl mnop"})),
                )
                .await;
            assert_eq!(s, StatusCode::OK);
        }
        e
    }

    impl Env {
        async fn req(
            &self,
            c: &str,
            m: Method,
            uri: &str,
            b: Option<Value>,
        ) -> (StatusCode, Value) {
            let (s, _, v) = call(self.app.clone(), m, uri, Some(c), b).await;
            (s, v)
        }

        /// Saves `pattern()` as `u` over `mails`.
        async fn save(
            &self,
            u: &AuthUser,
            mails: Vec<(u64, Vec<u8>)>,
        ) -> Result<PatternOut, AppError> {
            save_with(
                &self.st,
                u,
                &Fake::with(mails),
                PatternIn {
                    pattern: pattern(),
                    replaces: None,
                    words: vec![],
                },
            )
            .await
        }

        async fn endpoint(&self, base: &str) {
            let (s, _) = self
                .req(
                    &self.cadm,
                    Method::PUT,
                    "/api/admin/llm-endpoint",
                    Some(json!({"base_url": base, "model": "llama-x"})),
                )
                .await;
            assert_eq!(s, StatusCode::OK);
        }

        async fn run(&self, u: &AuthUser, f: &Fake) {
            sqlx::query!(
                "UPDATE mail_source SET state = 'dry_run' WHERE owner_id = $1",
                u.id
            )
            .execute(&self.su)
            .await
            .unwrap();
            let id = sqlx::query_scalar!("SELECT id FROM mail_source WHERE owner_id = $1", u.id)
                .fetch_one(&self.su)
                .await
                .unwrap();
            bank_import::run_with(&self.st, u.id, id, OffsetDateTime::now_utc(), f)
                .await
                .unwrap();
        }

        async fn stored(&self, u: &AuthUser) -> Vec<(i64, String, Option<String>)> {
            sqlx::query!("SELECT x_gm_msgid, outcome, reason FROM inbound_message WHERE owner_id = $1 ORDER BY x_gm_msgid", u.id)
                .fetch_all(&self.su)
                .await
                .unwrap()
                .into_iter()
                .map(|r| (r.x_gm_msgid, r.outcome, r.reason))
                .collect()
        }
    }

    fn err<T>(r: Result<T, AppError>) -> AppError {
        r.err().expect("expected an error")
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn review_ignore_preview_save_backlog_and_retry_are_owner_scoped(pool: PgPool) {
        let e = setup(pool).await;
        let subject = "Aviso [Canales]+ (prueba)";
        let notice = mail_from(BANK, subject, "Mensaje sobre el horario");
        let f = Fake::with(vec![
            (1, notice.clone()),
            (2, notice.clone()),
            (3, notice.clone()),
            (
                4,
                mail_from("alertas.baccredomatic.com", subject, "Otro remitente"),
            ),
            (
                5,
                mail_from(BANK, "Aviso [Canales] (prueba)", "Otro asunto"),
            ),
        ]);
        e.run(&e.a, &f).await;
        e.run(&e.b, &f).await;
        let pool = &e.su;
        let queued = |owner| async move {
            sqlx::query_as::<_, (i64, Uuid)>(
                "SELECT x_gm_msgid, id FROM inbound_message WHERE owner_id = $1",
            )
            .bind(owner)
            .fetch_all(pool)
            .await
            .unwrap()
            .into_iter()
            .collect::<HashMap<_, _>>()
        };
        let rows = queued(e.a.id).await;
        let other = queued(e.b.id).await[&1];
        let anchor = rows[&1];
        let url = format!("/api/review/bank/{anchor}/ignore-rule");
        for cookie in [&e.cb, &e.cadm] {
            assert_eq!(
                e.req(cookie, Method::GET, &url, None).await.0,
                StatusCode::NOT_FOUND
            );
            assert_eq!(
                e.req(
                    cookie,
                    Method::POST,
                    &url,
                    Some(json!({"domain": BANK, "subject": subject, "previewed_ids": []}))
                )
                .await
                .0,
                StatusCode::NOT_FOUND
            );
        }
        let before = e.stored(&e.a).await;
        let preview = serde_json::to_value(
            review_ignore::preview_with(&e.st, &e.a, &f, anchor)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(preview["domain"], BANK);
        assert_eq!(preview["subject"], subject);
        let ids: HashSet<Uuid> = preview["matches"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| serde_json::from_value(r["id"].clone()).unwrap())
            .collect();
        assert_eq!(ids, HashSet::from([rows[&1], rows[&2], rows[&3]]));
        assert_eq!(e.stored(&e.a).await, before);
        assert_eq!(
            e.req(&e.ca, Method::GET, "/api/bank-import/patterns", None)
                .await
                .1,
            json!([])
        );

        let input = |domain: &str, ids: Vec<Uuid>| {
            serde_json::from_value(
                json!({"domain": domain, "subject": subject, "previewed_ids": ids}),
            )
            .unwrap()
        };
        assert!(matches!(
            review_ignore::save_with(&e.st, &e.a, &f, anchor, input("other.example", vec![])).await,
            Err(AppError::Conflict("review_ignore_changed"))
        ));
        let save_future = || review_ignore::save_with(&e.st, &e.a, &f, anchor, input(BANK, vec![]));
        let (first, retry) = tokio::join!(save_future(), save_future());
        let first = serde_json::to_value(first.unwrap()).unwrap();
        assert_eq!(serde_json::to_value(retry.unwrap()).unwrap(), first);
        assert_eq!(first["moved"], 0);
        assert_eq!(e.stored(&e.a).await, before);

        // A new arrival was never previewed. A previewed message is dismissed while save reads its headers.
        f.mails.lock().unwrap().push((6, notice.clone()));
        let mut tx = as_user(&e.st.pool, e.a.id).await.unwrap();
        sqlx::query("INSERT INTO inbound_message (owner_id, source_id, x_gm_msgid, internal_date, outcome)
                     SELECT pw_uid(), id, 6, now(), 'unparsed' FROM mail_source WHERE owner_id = pw_uid()")
            .execute(&mut *tx).await.unwrap();
        tx.commit().await.unwrap();
        *f.dismiss_on_review_read.lock().unwrap() = Some((e.su.clone(), rows[&2]));
        let save_backlog = || {
            review_ignore::save_with(
                &e.st,
                &e.a,
                &f,
                anchor,
                input(
                    BANK,
                    vec![rows[&1], rows[&2], rows[&3], rows[&4], rows[&5], other],
                ),
            )
        };
        let saved = serde_json::to_value(save_backlog().await.unwrap()).unwrap();
        assert_eq!(saved["id"], first["id"]);
        assert_eq!(saved["moved"], 2);
        assert_eq!(
            serde_json::to_value(save_backlog().await.unwrap()).unwrap()["moved"],
            0
        );
        for (id, outcome, _) in e.stored(&e.a).await {
            assert_eq!(
                outcome,
                if [1, 3].contains(&id) {
                    "ignored"
                } else {
                    "unparsed"
                }
            );
        }
        assert!(e.stored(&e.b).await.iter().all(|(_, o, _)| o == "unparsed"));

        let pat_url = format!(
            "/api/bank-import/patterns/{}",
            first["id"].as_str().unwrap()
        );
        let (_, patterns) = e
            .req(&e.ca, Method::GET, "/api/bank-import/patterns", None)
            .await;
        assert_eq!(patterns.as_array().unwrap().len(), 1);
        assert_eq!(patterns[0]["exact_subject"], subject);
        assert_eq!(patterns[0]["shared"], false);
        assert_eq!(
            e.req(&e.cadm, Method::GET, "/api/bank-import/patterns", None)
                .await
                .1,
            json!([])
        );
        assert_eq!(
            e.req(
                &e.cadm,
                Method::PATCH,
                &pat_url,
                Some(json!({"disabled": true}))
            )
            .await
            .0,
            StatusCode::NOT_FOUND
        );
        f.mails.lock().unwrap().push((7, notice.clone()));
        e.run(&e.a, &f).await;
        assert_eq!(e.stored(&e.a).await.last().unwrap().1, "ignored");
        assert_eq!(
            e.req(
                &e.ca,
                Method::PATCH,
                &pat_url,
                Some(json!({"disabled": true}))
            )
            .await
            .0,
            StatusCode::OK
        );
        assert_eq!(
            serde_json::to_value(save_backlog().await.unwrap()).unwrap()["disabled"],
            true
        );
        f.mails.lock().unwrap().push((8, notice));
        e.run(&e.a, &f).await;
        assert_eq!(e.stored(&e.a).await.last().unwrap().1, "unparsed");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn review_ignore_checks_purchases_with_the_same_subject_before_moving_the_queue(
        pool: PgPool,
    ) {
        let e = setup(pool).await;
        let raw = include_bytes!("../../../bank_mail/tests/fixtures/bncr/purchase-crc.fixture.txt")
            .to_vec();
        let mail = parse::decode(&raw).unwrap();
        let subject = &mail.literal_subject;
        let notice = mail_from(&mail.from_domain, subject, "Aviso de mantenimiento");
        let f = Fake::with(vec![(1, notice), (2, raw)]);
        e.run(&e.a, &f).await;
        // Simulate an older queue row created before the built-in purchase parser shipped.
        sqlx::query("UPDATE inbound_message SET outcome = 'unparsed', template = NULL WHERE owner_id = $1 AND x_gm_msgid = 2")
            .bind(e.a.id).execute(&e.su).await.unwrap();
        let ids: Vec<Uuid> = sqlx::query_scalar(
            "SELECT id FROM inbound_message WHERE owner_id = $1 ORDER BY x_gm_msgid",
        )
        .bind(e.a.id)
        .fetch_all(&e.su)
        .await
        .unwrap();
        let preview = serde_json::to_value(
            review_ignore::preview_with(&e.st, &e.a, &f, ids[0])
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(preview["matches"].as_array().unwrap().len(), 1);
        assert_eq!(preview["built_in_format"], true);
        let input = serde_json::from_value(
            json!({"domain": mail.from_domain, "subject": subject, "previewed_ids": ids}),
        )
        .unwrap();
        let saved = serde_json::to_value(
            review_ignore::save_with(&e.st, &e.a, &f, ids[0], input)
                .await
                .unwrap(),
        )
        .unwrap();
        // a notice sharing the subject of a built-in format is never ignored: both stay in Review
        assert_eq!(saved["moved"], 0);
        assert_eq!(e.stored(&e.a).await[0].1, "unparsed");
        assert_eq!(e.stored(&e.a).await[1].1, "unparsed");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn coverage_gate_is_ninety_percent(pool: PgPool) {
        let e = setup(pool).await;
        // 8 of 10 read: refused
        let mut m: Vec<_> = (1..=8).map(good).collect();
        m.extend((9..=10).map(bad));
        assert_eq!(
            err(e.save(&e.a, m).await),
            AppError::Validation("coverage_too_low")
        );
        // nothing matched at all: refused too
        let none = vec![(1, mail("Otra cosa", "x"))];
        assert_eq!(
            err(e.save(&e.a, none).await),
            AppError::Validation("coverage_too_low")
        );
        // 9 of 10: saved
        let mut m: Vec<_> = (1..=9).map(good).collect();
        m.push(bad(10));
        let p = e.save(&e.a, m).await.unwrap();
        assert!(p.mine && !p.shared && p.domain == DOMAIN);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn validate_counts_and_preview(pool: PgPool) {
        let e = setup(pool).await;
        let m = vec![good(1), good(2), bad(3), (4, mail("Otra cosa", "x"))];
        let r = validate_with(
            &e.st,
            &e.a,
            &Fake::with(m),
            PatternIn {
                pattern: pattern(),
                replaces: None,
                words: vec![],
            },
        )
        .await
        .unwrap();
        assert_eq!(
            (r.read, r.failed, r.not_matched, r.coverage_pct, r.can_save),
            (2, 1, 1, 66, false)
        );
        let first = r.items.iter().find(|i| i.msgid == "1").unwrap();
        assert_eq!(
            (
                first.status.as_str(),
                first.amount.as_deref(),
                first.merchant.as_deref()
            ),
            ("read", Some("1.5000"), Some("Tienda Uno"))
        );
        assert!(
            r.items
                .iter()
                .any(|i| i.status == "not_matched" && i.subject == "Otra cosa")
        );
        // a pattern that fails the privacy gate never reaches the mailbox
        let mut p = pattern();
        p["fields"]["merchant"]["label"] = json!("Cuenta 98765");
        let r = validate_with(
            &e.st,
            &e.a,
            &Fake::default(),
            PatternIn {
                pattern: p,
                replaces: None,
                words: vec![],
            },
        )
        .await;
        assert_eq!(err(r), AppError::Validation("pattern_invalid"));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn private_until_an_admin_shares(pool: PgPool) {
        let e = setup(pool).await;
        let ok: Vec<_> = (1..=3).map(good).collect();
        let p = e.save(&e.a, ok.clone()).await.unwrap();
        let uri = format!("/api/bank-import/patterns/{}", p.id);
        // the creator and an admin see it, another user does not (and cannot touch it: 404)
        for (c, n, who) in [
            (&e.ca, 1, json!(null)),
            (&e.cb, 0, json!(null)),
            (&e.cadm, 1, json!("a@x.io")),
        ] {
            let (s, v) = e
                .req(c, Method::GET, "/api/bank-import/patterns", None)
                .await;
            assert_eq!((s, v.as_array().unwrap().len()), (StatusCode::OK, n));
            // only an admin is told who made it
            assert!(n == 0 || v[0]["creator"] == who, "{v}");
        }
        assert_eq!(
            e.req(&e.cb, Method::PATCH, &uri, Some(json!({"disabled": true})))
                .await
                .0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            e.req(&e.cb, Method::DELETE, &uri, None).await.0,
            StatusCode::NOT_FOUND
        );
        // only an admin shares it
        assert_eq!(
            e.req(&e.ca, Method::PATCH, &uri, Some(json!({"shared": true})))
                .await
                .0,
            StatusCode::FORBIDDEN
        );
        let (s, v) = e
            .req(&e.cadm, Method::PATCH, &uri, Some(json!({"shared": true})))
            .await;
        assert_eq!(
            (s, v["shared"].clone(), v["mine"].clone()),
            (StatusCode::OK, json!(true), json!(false))
        );
        // now everyone reads it, but a plain user can neither change nor delete a shared one
        let (_, v) = e
            .req(&e.cb, Method::GET, "/api/bank-import/patterns", None)
            .await;
        assert_eq!(v.as_array().unwrap().len(), 1);
        for (m, b) in [
            (Method::PATCH, Some(json!({"disabled": true}))),
            (Method::DELETE, None),
        ] {
            assert_eq!(
                e.req(&e.cb, m.clone(), &uri, b.clone()).await.0,
                StatusCode::FORBIDDEN,
                "b {m}"
            );
            assert_eq!(
                e.req(&e.ca, m.clone(), &uri, b).await.0,
                StatusCode::FORBIDDEN,
                "creator {m}"
            );
        }
        // an admin disables, then deletes
        assert_eq!(
            e.req(
                &e.cadm,
                Method::PATCH,
                &uri,
                Some(json!({"disabled": true}))
            )
            .await
            .1["disabled"],
            true
        );
        assert_eq!(
            e.req(&e.cadm, Method::DELETE, &uri, None).await.0,
            StatusCode::OK
        );
        assert_eq!(
            e.req(&e.cadm, Method::DELETE, &uri, None).await.0,
            StatusCode::NOT_FOUND
        );
        // an admin's own is shared at once
        assert!(e.save(&e.adm, ok).await.unwrap().shared);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_user_mutes_a_shared_pattern_for_themselves_only(pool: PgPool) {
        let e = setup(pool).await;
        let p = e.save(&e.adm, (1..=3).map(good).collect()).await.unwrap();
        assert!(p.shared);
        let uri = format!("/api/bank-import/patterns/{}/mute", p.id);
        let muted = |v: &Value| v["muted"].clone();
        let (s, v) = e
            .req(&e.cb, Method::PUT, &uri, Some(json!({"muted": true})))
            .await;
        assert_eq!(
            (s, muted(&v), v["disabled"].clone()),
            (StatusCode::OK, json!(true), json!(false))
        );
        // idempotent, and only b is affected
        e.req(&e.cb, Method::PUT, &uri, Some(json!({"muted": true})))
            .await;
        let list = |c: &String| {
            let c = c.clone();
            let app = e.app.clone();
            async move {
                let (_, _, v) = call(
                    app,
                    Method::GET,
                    "/api/bank-import/patterns",
                    Some(&c),
                    None,
                )
                .await;
                v[0]["muted"].clone()
            }
        };
        assert_eq!(list(&e.cb).await, json!(true));
        assert_eq!(list(&e.ca).await, json!(false));
        // the job of b skips it, a still uses it
        let layers = |u: Uuid| {
            let st = e.st.clone();
            async move {
                let mut tx = crate::db::as_user(&st.pool, u).await.unwrap();
                let map = store::user_map(&mut tx).await.unwrap();
                store::active_patterns(&mut tx, &map)
                    .await
                    .unwrap()
                    .shared
                    .len()
            }
        };
        assert_eq!((layers(e.b.id).await, layers(e.a.id).await), (0, 1));
        // unmute, and a pattern nobody can see is not found
        let (_, v) = e
            .req(&e.cb, Method::PUT, &uri, Some(json!({"muted": false})))
            .await;
        assert_eq!(muted(&v), json!(false));
        assert_eq!(layers(e.b.id).await, 1);
        let private = e.save(&e.a, (1..=3).map(good).collect()).await.unwrap();
        assert_eq!(
            e.req(
                &e.cb,
                Method::PUT,
                &format!("/api/bank-import/patterns/{}/mute", private.id),
                Some(json!({"muted": true}))
            )
            .await
            .0,
            StatusCode::NOT_FOUND
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn rls_blocks_a_forged_share_and_foreign_rows(pool: PgPool) {
        let e = setup(pool).await;
        let p = e.save(&e.a, (1..=3).map(good).collect()).await.unwrap();
        // the app role itself cannot insert a shared row or flip it, however the handler is written
        let mut tx = as_user(&e.st.pool, e.a.id).await.unwrap();
        let ins = sqlx::query!("INSERT INTO bank_pattern (domain, pattern, created_by, shared) VALUES ('x.example', '{}', pw_uid(), true)")
            .execute(&mut *tx)
            .await;
        assert!(ins.is_err());
        drop(tx);
        let mut tx = as_user(&e.st.pool, e.a.id).await.unwrap();
        let n = sqlx::query!("UPDATE bank_pattern SET shared = true WHERE id = $1", p.id)
            .execute(&mut *tx)
            .await;
        assert!(n.is_err());
        drop(tx);
        let mut tx = as_user(&e.st.pool, e.b.id).await.unwrap();
        let n = sqlx::query!(
            "UPDATE bank_pattern SET disabled = true WHERE id = $1",
            p.id
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        assert_eq!(n.rows_affected(), 0);
        let mut tx = as_user(&e.st.pool, e.b.id).await.unwrap();
        let none = sqlx::query_scalar!("SELECT count(*) FROM bank_pattern")
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(none, Some(0));
        // regenerating someone else's private pattern is a 404, not a leak
        let r = save_with(
            &e.st,
            &e.b,
            &Fake::with((1..=3).map(good).collect()),
            PatternIn {
                pattern: pattern(),
                replaces: Some(p.id),
                words: vec![],
            },
        )
        .await;
        assert_eq!(err(r), AppError::NotFound);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn job_uses_the_pattern_for_its_creator_until_shared(pool: PgPool) {
        let e = setup(pool).await;
        let p = e.save(&e.a, (1..=3).map(good).collect()).await.unwrap();
        let mails = Fake::with(vec![good(11)]);
        e.run(&e.a, &mails).await;
        // the creator's job also searches the pattern's sender; the other user's mail stays unread by the pattern
        assert_eq!(*mails.extra.lock().unwrap(), vec![DOMAIN.to_string()]);
        e.run(&e.b, &mails).await;
        assert!(mails.extra.lock().unwrap().is_empty());
        assert_eq!(e.stored(&e.a).await[0].1, "txn");
        assert_eq!(e.stored(&e.b).await[0].1, "unparsed");
        let a_bank = sqlx::query_scalar!(
            "SELECT bank FROM inbound_message WHERE owner_id = $1",
            e.a.id
        )
        .fetch_one(&e.su)
        .await
        .unwrap();
        assert_eq!(a_bank.as_deref(), Some(DOMAIN));
        // shared: a new mail of the other user is read
        let r = e
            .req(
                &e.cadm,
                Method::PATCH,
                &format!("/api/bank-import/patterns/{}", p.id),
                Some(json!({"shared": true})),
            )
            .await;
        assert_eq!(r.0, StatusCode::OK);
        e.run(&e.b, &Fake::with(vec![good(12)])).await;
        assert_eq!(e.stored(&e.b).await[1].1, "txn");
        // disabled: no longer applied
        e.req(
            &e.cadm,
            Method::PATCH,
            &format!("/api/bank-import/patterns/{}", p.id),
            Some(json!({"disabled": true})),
        )
        .await;
        e.run(&e.b, &Fake::with(vec![good(13)])).await;
        assert_eq!(e.stored(&e.b).await[2].1, "unparsed");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_failing_pattern_flags_format_changed(pool: PgPool) {
        let e = setup(pool).await;
        e.save(&e.a, (1..=3).map(good).collect()).await.unwrap();
        e.run(&e.a, &Fake::with(vec![good(11), bad(12)])).await;
        let s = e.stored(&e.a).await;
        assert_eq!(
            (s[0].1.as_str(), s[1].1.as_str(), s[1].2.as_deref()),
            ("txn", "error", Some("format_changed"))
        );
        let (_, v) = e
            .req(&e.ca, Method::GET, "/api/bank-import/patterns", None)
            .await;
        assert_eq!(v[0]["failing"], 1);
        // a second run over the same mails does not flag it again
        e.run(&e.a, &Fake::with(vec![good(11), bad(12)])).await;
        let (_, v) = e
            .req(&e.ca, Method::GET, "/api/bank-import/patterns", None)
            .await;
        assert_eq!(v[0]["failing"], 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_stored_pattern_that_fails_the_real_map_is_skipped(pool: PgPool) {
        let e = setup(pool).await;
        // the user's own mailbox address inside a label: only the real map can tell
        let mut p = pattern();
        p["fields"]["merchant"]["label"] = json!("ma");
        sqlx::query!(
            "INSERT INTO bank_pattern (domain, pattern, created_by) VALUES ($1, $2, $3)",
            DOMAIN,
            p,
            e.a.id
        )
        .execute(&e.su)
        .await
        .unwrap();
        let mut tx = as_user(&e.st.pool, e.a.id).await.unwrap();
        let ok = store::active_patterns(&mut tx, &Map::default())
            .await
            .unwrap();
        assert_eq!(ok.all().count(), 1);
        let map = Map {
            names: vec!["ma".into()],
            ..Map::default()
        };
        let skipped = store::active_patterns(&mut tx, &map).await.unwrap();
        assert_eq!(skipped.all().count(), 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn own_pattern_is_a_priority_layer_over_the_shared_ones(pool: PgPool) {
        let e = setup(pool).await;
        let shared = e.save(&e.adm, (1..=3).map(good).collect()).await.unwrap();
        let mut tx = as_user(&e.st.pool, e.b.id).await.unwrap();
        assert_eq!(
            store::active_patterns(&mut tx, &Map::default())
                .await
                .unwrap()
                .all()
                .count(),
            1
        );
        drop(tx);
        // b regenerates it: a private copy of their own, the broken shared one stays for the others
        let mine = save_with(
            &e.st,
            &e.b,
            &Fake::with((1..=3).map(good).collect()),
            PatternIn {
                pattern: pattern(),
                replaces: Some(shared.id),
                words: vec![],
            },
        )
        .await
        .unwrap();
        assert!(mine.id != shared.id && mine.mine && !mine.shared);
        // both stay, in layers: classify_layers lets the own one win only where it matches
        let mut tx = as_user(&e.st.pool, e.b.id).await.unwrap();
        let b = store::active_patterns(&mut tx, &Map::default())
            .await
            .unwrap();
        assert_eq!((b.own.len(), b.shared.len()), (1, 1));
        let mut tx = as_user(&e.st.pool, e.a.id).await.unwrap();
        assert_eq!(
            store::active_patterns(&mut tx, &Map::default())
                .await
                .unwrap()
                .all()
                .count(),
            1
        );
        // an admin regenerating updates in place
        let again = save_with(
            &e.st,
            &e.adm,
            &Fake::with((1..=3).map(good).collect()),
            PatternIn {
                pattern: pattern(),
                replaces: Some(shared.id),
                words: vec![],
            },
        )
        .await
        .unwrap();
        assert_eq!(again.id, shared.id);
    }

    const BANK: &str = "baccredomatic.com";

    fn bank_pattern() -> Value {
        let mut p = pattern();
        p["domain"] = BANK.into();
        p
    }
    /// A mail no built-in template reads (unknown subject) from a listed bank domain.
    fn bank_good(n: u64) -> (u64, Vec<u8>) {
        (
            n,
            mail_from(
                BANK,
                "Compra aprobada",
                &format!("Monto: CRC {n}.50\r\nFecha: 10/11/2026\r\nComercio: Tienda Uno\r\n"),
            ),
        )
    }
    async fn save_bank(e: &Env, u: &AuthUser, mails: Vec<(u64, Vec<u8>)>) -> PatternOut {
        save_with(
            &e.st,
            u,
            &Fake::with(mails),
            PatternIn {
                pattern: bank_pattern(),
                replaces: None,
                words: vec![],
            },
        )
        .await
        .unwrap()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn admin_bank_pattern_saved_private(pool: PgPool) {
        let e = setup(pool).await;
        let p = save_bank(&e, &e.adm, (1..=3).map(bank_good).collect()).await;
        assert!(p.mine && !p.shared && p.domain == BANK);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn share_bank_pattern_refused(pool: PgPool) {
        let e = setup(pool).await;
        let p = save_bank(&e, &e.adm, (1..=3).map(bank_good).collect()).await;
        let (s, v) = e
            .req(
                &e.cadm,
                Method::PATCH,
                &format!("/api/bank-import/patterns/{}", p.id),
                Some(json!({"shared": true})),
            )
            .await;
        assert_eq!(
            (s, v["code"].clone()),
            (StatusCode::BAD_REQUEST, json!("bank_pattern_private"))
        );
        // unsharing and disabling stay possible
        let (s, _) = e
            .req(
                &e.cadm,
                Method::PATCH,
                &format!("/api/bank-import/patterns/{}", p.id),
                Some(json!({"shared": false})),
            )
            .await;
        assert_eq!(s, StatusCode::OK);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn non_bank_admin_pattern_still_shared(pool: PgPool) {
        let e = setup(pool).await;
        assert!(
            e.save(&e.adm, (1..=3).map(good).collect())
                .await
                .unwrap()
                .shared
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn bank_pattern_coverage_counts_only_unparsed(pool: PgPool) {
        let e = setup(pool).await;
        let purchase = std::fs::read(format!(
            "{}/../bank_mail/tests/fixtures/bac/purchase-1.fixture.txt",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap();
        let mut mails = vec![(1, purchase)];
        mails.extend((2..=3).map(bank_good));
        let out = check(
            &e.st,
            &e.a,
            &Fake::with(mails),
            &parse_pattern(bank_pattern()).unwrap(),
            &[],
        )
        .await
        .unwrap();
        assert_eq!((out.read, out.failed, out.items.len()), (2, 0, 2));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn other_users_bank_pattern_not_applied(pool: PgPool) {
        let e = setup(pool).await;
        save_bank(&e, &e.a, (1..=3).map(bank_good).collect()).await;
        e.run(&e.a, &Fake::with(vec![bank_good(11)])).await;
        e.run(&e.b, &Fake::with(vec![bank_good(12)])).await;
        assert_eq!(e.stored(&e.a).await[0].1, "txn");
        assert_eq!(e.stored(&e.b).await[0].1, "unparsed");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_shared_row_on_a_bank_domain_is_skipped(pool: PgPool) {
        let e = setup(pool).await;
        let p = save_bank(&e, &e.a, (1..=3).map(bank_good).collect()).await;
        // forged past the API: even shared, it never applies to another user
        sqlx::query!("UPDATE bank_pattern SET shared = true WHERE id = $1", p.id)
            .execute(&e.su)
            .await
            .unwrap();
        let mut tx = as_user(&e.st.pool, e.b.id).await.unwrap();
        let act = store::active_patterns(&mut tx, &Map::default())
            .await
            .unwrap();
        assert_eq!(act.all().count(), 0);
        drop(tx);
        // and it is not offered in the list either
        let (_, v) = e
            .req(&e.cb, Method::GET, "/api/bank-import/patterns", None)
            .await;
        assert!(v.as_array().unwrap().is_empty());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn sender_list_is_subject_and_date_only(pool: PgPool) {
        let e = setup(pool).await;
        let f = Fake::with(vec![good(1), (2, mail("Otra cosa", "Monto: CRC 9.50"))]);
        let l = sender_mails_with(&e.st, &e.a, DOMAIN, &f).await.unwrap();
        assert_eq!(l.len(), 2);
        assert_eq!(l[1].subject, "Otra cosa");
        assert!(!serde_json::to_string(&l[1].date).unwrap().is_empty());
        // shared providers and bad names are not sender domains
        // a listed bank is a sender here: an own pattern may read the mails no template reads
        assert!(
            sender_mails_with(&e.st, &e.a, "baccredomatic.com", &f)
                .await
                .is_ok()
        );
        for d in ["gmail.com", "co.cr", "no es un dominio"] {
            assert_eq!(
                err(sender_mails_with(&e.st, &e.a, d, &f).await),
                AppError::Validation("invalid_domain"),
                "{d}"
            );
        }
    }

    fn name_mail() -> (u64, Vec<u8>) {
        (
            1,
            mail(
                "Compra aprobada",
                "Estimado Juan Carlos Mora\r\nMonto: CRC 5.50\r\nFecha: 10/11/2026\r\nComercio: Tienda Uno\r\n",
            ),
        )
    }

    fn samples(words: &[&str]) -> SamplesIn {
        SamplesIn {
            domain: DOMAIN.into(),
            msgids: vec!["1".into()],
            words: words.iter().map(|w| w.to_string()).collect(),
            not_personal: vec![],
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn residual_personal_data_blocks_sending(pool: PgPool) {
        let e = setup(pool).await;
        let (url, seen) = fake(200, chat_body(&pattern_json()), Wait::ZERO).await;
        e.endpoint(&format!("{url}/v1")).await;
        let f = Fake::with(vec![name_mail()]);
        // the preview shows the leftover name and says it is not clean
        let a = anonymize_with(&e.st, &e.a, &f, samples(&[])).await.unwrap();
        assert!(
            !a.clean
                && a.samples[0]
                    .candidates
                    .iter()
                    .any(|c| c.contains("Juan Carlos"))
        );
        assert_eq!(a.provider.as_deref(), Some("compatible"));
        // generate refuses and sends nothing
        assert_eq!(
            err(generate_with(&e.st, &e.a, &f, samples(&[])).await),
            AppError::Validation("samples_not_anonymous")
        );
        assert!(seen.lock().unwrap().is_empty());
        // marking the words clears the residual; only then the anonymized text goes out
        let words = ["Juan Carlos Mora", "Tienda Uno"];
        let a = anonymize_with(&e.st, &e.a, &f, samples(&words))
            .await
            .unwrap();
        assert!(a.clean, "{:?}", a.samples[0].candidates);
        let g = generate_with(&e.st, &e.a, &f, samples(&words))
            .await
            .unwrap();
        assert_eq!(
            (g.provider.as_str(), g.pattern["domain"].as_str()),
            ("compatible", Some(DOMAIN))
        );
        let sent = seen.lock().unwrap().clone();
        assert!(sent.contains("Subject: Compra aprobada") && sent.contains("Comercio"));
        assert!(
            !sent.contains("Juan Carlos") && !sent.contains("Mora") && !sent.contains("Tienda Uno")
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn confirmed_candidates_stop_blocking_and_replaced_values_are_listed(pool: PgPool) {
        let e = setup(pool).await;
        let (url, seen) = fake(200, chat_body(&pattern_json()), Wait::ZERO).await;
        e.endpoint(&format!("{url}/v1")).await;
        let f = Fake::with(vec![name_mail()]);
        let mut b = samples(&["Tienda Uno"]);
        let first = anonymize_with(&e.st, &e.a, &f, b.clone()).await.unwrap();
        assert!(!first.clean);
        b.not_personal = first.samples[0].candidates.clone();
        let a = anonymize_with(&e.st, &e.a, &f, b.clone()).await.unwrap();
        assert!(a.clean && a.samples[0].text.contains("Juan Carlos Mora"));
        // the fake digits of the amount are listed, the kept name is not
        assert!(!a.samples[0].replaced.is_empty());
        assert!(!a.samples[0].replaced.iter().any(|w| w == "Juan"));
        generate_with(&e.st, &e.a, &f, b).await.unwrap();
        assert!(seen.lock().unwrap().contains("Juan Carlos Mora"));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_holders_name_is_always_hidden_and_not_personal_cannot_clear_it(pool: PgPool) {
        let e = setup(pool).await;
        let f = Fake::with(vec![name_mail()]);
        // the display name joins the map: the greeting is anonymized and is not even a candidate
        sqlx::query!(
            "UPDATE app_user SET display_name = 'Juan Carlos Mora' WHERE id = $1",
            e.a.id
        )
        .execute(&e.su)
        .await
        .unwrap();
        let a = anonymize_with(&e.st, &e.a, &f, samples(&["Tienda Uno"]))
            .await
            .unwrap();
        assert!(
            a.clean && !a.samples[0].text.contains("Juan Carlos"),
            "{}",
            a.samples[0].text
        );
        // the user's own variants (comma-separated) too, and "not personal" cannot bring any of them back
        sqlx::query!(
            "UPDATE app_user SET display_name = '' WHERE id = $1",
            e.a.id
        )
        .execute(&e.su)
        .await
        .unwrap();
        let (s, v) = e
            .req(
                &e.ca,
                Method::PUT,
                "/api/me/llm/names",
                Some(json!({"names": "Mora Carlos, J. C. Mora"})),
            )
            .await;
        assert_eq!(
            (s, v["holder_names"].clone()),
            (StatusCode::OK, json!("Mora Carlos, J. C. Mora"))
        );
        let mut b = samples(&["Tienda Uno"]);
        b.not_personal = vec![
            "Estimado Juan Carlos Mora".into(),
            "Juan Carlos Mora".into(),
        ];
        let first = anonymize_with(&e.st, &e.a, &f, samples(&["Tienda Uno"]))
            .await
            .unwrap();
        assert!(!first.clean, "without the name it is only a candidate");
        sqlx::query!(
            "UPDATE app_user SET display_name = 'Juan Carlos Mora' WHERE id = $1",
            e.a.id
        )
        .execute(&e.su)
        .await
        .unwrap();
        let a = anonymize_with(&e.st, &e.a, &f, b).await.unwrap();
        assert!(!a.samples[0].text.contains("Juan Carlos"));
        // too many "not personal" entries are refused like too many hidden words
        let mut b = samples(&[]);
        b.not_personal = (0..30).map(|i| format!("Palabra Uno{i}")).collect();
        assert_eq!(
            err(anonymize_with(&e.st, &e.a, &f, b).await),
            AppError::Validation("invalid_words")
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn every_word_of_the_holders_name_is_hidden_alone(pool: PgPool) {
        let e = setup(pool).await;
        sqlx::query!(
            "UPDATE app_user SET display_name = 'John Doe Smith' WHERE id = $1",
            e.a.id
        )
        .execute(&e.su)
        .await
        .unwrap();
        let (s, _) = e
            .req(
                &e.ca,
                Method::PUT,
                "/api/me/llm/names",
                Some(json!({"names": "JOSÉ PEREZ, J. Mora"})),
            )
            .await;
        assert_eq!(s, StatusCode::OK);
        // first name alone, a surname alone, accented vs plain, upper case, a variant's word
        let body = "Estimado JOHN:\r\nSr. Doe, gracias.\r\nJose Perez pago.\r\nsmith y Mora tambien.\r\nCompra en Tienda Doe Hnos\r\nMonto: CRC 5.50\r\n";
        let f = Fake::with(vec![(1, mail("Compra aprobada", body))]);
        let a = anonymize_with(&e.st, &e.a, &f, samples(&[])).await.unwrap();
        let t = &a.samples[0].text;
        for w in ["JOHN", "Doe", "Jose", "Perez", "smith", "Mora"] {
            assert!(!t.contains(w), "{w} leaked: {t}");
        }
        // an unrelated merchant containing a holder word is hidden too: privacy beats the false positive
        assert!(!t.contains("Tienda Doe"), "{t}");
        // "not personal" never keeps a phrase holding one of those words (any case or accent)
        let holder = holder_names(&mut as_user(&e.st.pool, e.a.id).await.unwrap())
            .await
            .unwrap();
        for c in ["Estimado John", "DOE Smith", "Jose Mora", "Perez"] {
            assert!(!clears(&holder, &[c.to_string()], c), "{c}");
        }
        assert!(clears(
            &holder,
            &["Tienda Ejemplo Uno".to_string()],
            "Tienda Ejemplo Uno"
        ));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_single_word_display_name_is_hidden_outside_a_name_like_context(pool: PgPool) {
        let e = setup(pool).await;
        sqlx::query!(
            "UPDATE app_user SET display_name = 'Maria' WHERE id = $1",
            e.a.id
        )
        .execute(&e.su)
        .await
        .unwrap();
        let body = "Pago a Maria Fernanda\r\nTienda maria hnos\r\nMonto: CRC 5.50\r\n";
        let f = Fake::with(vec![(1, mail("Compra aprobada", body))]);
        let a = anonymize_with(&e.st, &e.a, &f, samples(&[])).await.unwrap();
        let t = a.samples[0].text.to_lowercase();
        assert!(!t.contains("maria"), "{t}");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn not_personal_never_clears_digits_emails_or_urls(pool: PgPool) {
        let e = setup(pool).await;
        let card = format!("{}{}", "4111", "1111".repeat(3));
        let iban = format!("CR{}{}", "0501520200", "1026284066");
        let mail_addr = format!("juan.mora{}correo-ejemplo.test", '@');
        let body = format!(
            "Tarjeta {card}\r\nCuenta {iban}\r\nEscriba a {mail_addr}\r\nVea https://banco-ejemplo.test/r/abcdef1234567890abcdef?u=123456\r\nMonto: CRC 5.50\r\n"
        );
        let f = Fake::with(vec![(1, mail("Compra aprobada", &body))]);
        let mut b = samples(&[]);
        b.not_personal = vec![
            card.clone(),
            iban.clone(),
            mail_addr.clone(),
            "abcdef1234567890abcdef".into(),
            "123456".into(),
        ];
        let a = anonymize_with(&e.st, &e.a, &f, b).await.unwrap();
        let t = &a.samples[0].text;
        for secret in [
            &card,
            &iban,
            &mail_addr,
            &"abcdef1234567890abcdef".to_string(),
        ] {
            assert!(!t.contains(secret.as_str()), "{secret} leaked: {t}");
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn generate_needs_a_provider_and_the_users_own_mail(pool: PgPool) {
        let e = setup(pool).await;
        let f = Fake::with(vec![(1, mail("Compra aprobada", "Monto: CRC 5.50"))]);
        assert_eq!(
            err(generate_with(&e.st, &e.a, &f, samples(&[])).await),
            AppError::Conflict("llm_not_configured")
        );
        // the preview still works, naming no provider
        assert!(
            anonymize_with(&e.st, &e.a, &f, samples(&[]))
                .await
                .unwrap()
                .provider
                .is_none()
        );
        // a message id that is not in the sender's mails is a 404, and 1-3 samples are required
        let mut s = samples(&[]);
        s.msgids = vec!["99".into()];
        assert_eq!(
            err(anonymize_with(&e.st, &e.a, &f, s).await),
            AppError::NotFound
        );
        let mut s = samples(&[]);
        s.msgids = vec![];
        assert_eq!(
            err(anonymize_with(&e.st, &e.a, &f, s).await),
            AppError::Validation("invalid_samples")
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn account_map_accepts_a_pattern_bank(pool: PgPool) {
        let e = setup(pool).await;
        let mut tx = as_user(&e.st.pool, e.a.id).await.unwrap();
        let acc = sqlx::query_scalar!("INSERT INTO account (owner_id, name, currency) VALUES ($1, 'Cuenta', 'CRC') RETURNING id", e.a.id)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let body = json!({"bank": DOMAIN, "hint": "card", "digits": "1234", "currency": "CRC", "account_id": acc});
        let put = |c: &'static str| {
            let (e, body) = (&e, body.clone());
            async move {
                let c = if c == "a" { &e.ca } else { &e.cb };
                e.req(c, Method::PUT, "/api/bank-import/account-map", Some(body))
                    .await
            }
        };
        assert_eq!(put("a").await.0, StatusCode::BAD_REQUEST);
        let p = e.save(&e.a, (1..=3).map(good).collect()).await.unwrap();
        assert_eq!(put("a").await.0, StatusCode::OK);
        // a private pattern is not another user's bank
        assert_eq!(put("b").await.0, StatusCode::BAD_REQUEST);
        // disabled: gone again
        e.req(
            &e.ca,
            Method::PATCH,
            &format!("/api/bank-import/patterns/{}", p.id),
            Some(json!({"disabled": true})),
        )
        .await;
        assert_eq!(put("a").await.0, StatusCode::BAD_REQUEST);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn own_model_is_optional_and_used_by_resolve(pool: PgPool) {
        let e = setup(pool).await;
        let put = |body: serde_json::Value| e.req(&e.ca, Method::PUT, "/api/me/llm", Some(body));
        let (s, v) = put(json!({"provider": "openai", "key": CANARY, "model": " gpt-x-1 "})).await;
        assert_eq!((s, v["model"].clone()), (StatusCode::OK, json!("gpt-x-1")));
        assert!(
            matches!(llm_routes::resolve(&e.st, e.a.id).await, Ok(llm::Provider::OpenAi { model: Some(m), .. }) if m == "gpt-x-1")
        );
        // empty = the default again
        let (_, v) = put(json!({"provider": "openai", "key": CANARY, "model": ""})).await;
        assert!(v["model"].is_null());
        assert!(matches!(
            llm_routes::resolve(&e.st, e.a.id).await,
            Ok(llm::Provider::OpenAi { model: None, .. })
        ));
        // only the model changes: the saved key of the same provider stays
        let (s, v) = put(json!({"provider": "openai", "model": "gpt-y"})).await;
        assert_eq!(
            (s, v["model"].clone(), v["set"].clone()),
            (StatusCode::OK, json!("gpt-y"), json!(true))
        );
        // another provider needs its own key
        let (s, _) = put(json!({"provider": "anthropic"})).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        let (s, v) = put(json!({"provider": "openai", "key": CANARY, "model": "a\nb"})).await;
        assert_eq!(
            (s, v["code"].clone()),
            (StatusCode::BAD_REQUEST, json!("invalid_model"))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn admin_endpoint_with_a_link_local_address_is_refused(pool: PgPool) {
        let e = setup(pool).await;
        let (s, v) = e
            .req(
                &e.cadm,
                Method::PUT,
                "/api/admin/llm-endpoint",
                Some(json!({"base_url": "http://metadata.test:8080/v1", "model": "m"})),
            )
            .await;
        assert_eq!(
            (s, v["code"].clone()),
            (StatusCode::BAD_REQUEST, json!("invalid_base_url"))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_key_is_write_only_and_resolution_order(pool: PgPool) {
        let e = setup(pool).await;
        let (s, put) = e
            .req(
                &e.ca,
                Method::PUT,
                "/api/me/llm",
                Some(json!({"provider": "anthropic", "key": CANARY})),
            )
            .await;
        assert_eq!(s, StatusCode::OK);
        let (_, got) = e.req(&e.ca, Method::GET, "/api/me/llm", None).await;
        for v in [&put, &got] {
            assert_eq!(
                (v["provider"].clone(), v["set"].clone(), v["active"].clone()),
                (json!("anthropic"), json!(true), json!("anthropic"))
            );
            assert!(v["updated_at"].is_string() && !v.to_string().contains(CANARY));
        }
        let sealed = sqlx::query_scalar!(
            "SELECT ciphertext FROM secret WHERE owner_id = $1 AND kind = 'llm_api_key'",
            e.a.id
        )
        .fetch_one(&e.su)
        .await
        .unwrap();
        assert!(!String::from_utf8_lossy(&sealed).contains(CANARY));
        assert!(
            matches!(llm_routes::resolve(&e.st, e.a.id).await, Ok(llm::Provider::Anthropic { key, .. }) if *key == CANARY)
        );
        // bad input is refused with a code and never echoed
        let (s, v) = e
            .req(
                &e.ca,
                Method::PUT,
                "/api/me/llm",
                Some(json!({"provider": "openai", "key": "bad\nkey"})),
            )
            .await;
        assert_eq!(
            (s, v["code"].clone()),
            (StatusCode::BAD_REQUEST, json!("invalid_key"))
        );
        assert_eq!(
            e.req(
                &e.ca,
                Method::PUT,
                "/api/me/llm",
                Some(json!({"provider": "openai"}))
            )
            .await
            .0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            e.req(
                &e.ca,
                Method::PUT,
                "/api/me/llm",
                Some(json!({"provider": "nope", "key": "k"}))
            )
            .await
            .0,
            StatusCode::BAD_REQUEST
        );
        // keys are per user
        assert!(matches!(
            err_of(llm_routes::resolve(&e.st, e.b.id).await),
            AppError::Conflict("llm_not_configured")
        ));
        // the admin endpoint is the fallback; "compatible" needs it
        assert_eq!(
            e.req(
                &e.cb,
                Method::PUT,
                "/api/me/llm",
                Some(json!({"provider": "compatible"}))
            )
            .await
            .0,
            StatusCode::CONFLICT
        );
        e.endpoint("http://127.0.0.1:11434/v1").await;
        let (s, v) = e
            .req(
                &e.cb,
                Method::PUT,
                "/api/me/llm",
                Some(json!({"provider": "compatible"})),
            )
            .await;
        assert_eq!(
            (s, v["active"].clone(), v["set"].clone()),
            (StatusCode::OK, json!("compatible"), json!(false))
        );
        // delete drops the key and the choice; the user falls back to the endpoint
        let (_, v) = e.req(&e.ca, Method::DELETE, "/api/me/llm", None).await;
        assert_eq!(
            (v["set"].clone(), v["provider"].clone(), v["active"].clone()),
            (json!(false), Value::Null, json!("compatible"))
        );
    }

    fn err_of<T>(r: Result<T, AppError>) -> AppError {
        err(r)
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn the_endpoint_is_admin_only_and_ssrf_guarded(pool: PgPool) {
        let e = setup(pool).await;
        let body =
            json!({"base_url": "http://127.0.0.1:11434/v1", "model": "llama-x", "key": CANARY});
        for (m, b) in [
            (Method::GET, None),
            (Method::PUT, Some(body.clone())),
            (Method::DELETE, None),
            (Method::POST, None),
        ] {
            let uri = if m == Method::POST {
                "/api/admin/llm-endpoint/test"
            } else {
                "/api/admin/llm-endpoint"
            };
            assert_eq!(
                e.req(&e.ca, m.clone(), uri, b).await.0,
                StatusCode::FORBIDDEN,
                "{m}"
            );
        }
        for url in [
            "file:///etc/passwd",
            "ftp://host/v1",
            "http://user:pw@host/v1",
            "http://host/v1?token=x",
            "not a url",
            "http://host/v1#f",
        ] {
            let mut b = body.clone();
            b["base_url"] = json!(url);
            let (s, v) = e
                .req(&e.cadm, Method::PUT, "/api/admin/llm-endpoint", Some(b))
                .await;
            assert_eq!(
                (s, v["code"].clone()),
                (StatusCode::BAD_REQUEST, json!("invalid_base_url")),
                "{url}"
            );
        }
        let (s, v) = e
            .req(&e.cadm, Method::PUT, "/api/admin/llm-endpoint", Some(body))
            .await;
        assert_eq!(
            (s, v["key_set"].clone(), v["configured"].clone()),
            (StatusCode::OK, json!(true), json!(true))
        );
        assert!(!v.to_string().contains(CANARY));
        // a plain user sees only that an endpoint exists, not its URL or key
        let (_, me) = e.req(&e.cb, Method::GET, "/api/me/llm", None).await;
        assert_eq!(
            (
                me["endpoint_configured"].clone(),
                me["endpoint_model"].clone()
            ),
            (json!(true), json!("llama-x"))
        );
        assert!(!me.to_string().contains("11434") && !me.to_string().contains(CANARY));
        // omitting the key keeps it; clear_key removes it; delete removes the endpoint
        let (_, v) = e
            .req(
                &e.cadm,
                Method::PUT,
                "/api/admin/llm-endpoint",
                Some(json!({"base_url": "http://127.0.0.1:11434/v1", "model": "m2"})),
            )
            .await;
        assert_eq!(
            (v["key_set"].clone(), v["model"].clone()),
            (json!(true), json!("m2"))
        );
        let (_, v) = e.req(&e.cadm, Method::PUT, "/api/admin/llm-endpoint", Some(json!({"base_url": "http://127.0.0.1:11434/v1", "model": "m2", "clear_key": true}))).await;
        assert_eq!(v["key_set"], false);
        assert_eq!(
            e.req(&e.cadm, Method::DELETE, "/api/admin/llm-endpoint", None)
                .await
                .0,
            StatusCode::OK
        );
        assert_eq!(
            e.req(&e.cadm, Method::GET, "/api/admin/llm-endpoint", None)
                .await
                .1["configured"],
            false
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn test_calls_reach_the_endpoint_without_mail(pool: PgPool) {
        let e = setup(pool).await;
        let (url, seen) = fake(200, chat_body("ok"), Wait::ZERO).await;
        let (s, v) = e.req(&e.ca, Method::POST, "/api/me/llm/test", None).await;
        assert_eq!(
            (s, v["code"].clone()),
            (StatusCode::CONFLICT, json!("llm_not_configured"))
        );
        e.endpoint(&format!("{url}/v1")).await;
        let (s, v) = e
            .req(&e.cadm, Method::POST, "/api/admin/llm-endpoint/test", None)
            .await;
        assert_eq!((s, v["ok"].clone()), (StatusCode::OK, json!(true)));
        let sent = seen.lock().unwrap().clone();
        assert!(sent.contains("ping") && sent.contains("llama-x") && !sent.contains("Subject"));
        // a refused key shows as a code
        let (url, _) = fake(401, "{}".into(), Wait::ZERO).await;
        e.endpoint(&format!("{url}/v1")).await;
        let (_, v) = e.req(&e.ca, Method::POST, "/api/me/llm/test", None).await;
        assert_eq!(
            (v["ok"].clone(), v["code"].clone()),
            (json!(false), json!("llm_auth"))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn anonymization_is_keyed_per_user_and_stable(pool: PgPool) {
        let e = setup(pool).await;
        let (url, seen) = fake(200, chat_body(&pattern_json()), Wait::ZERO).await;
        e.endpoint(&format!("{url}/v1")).await;
        let f = Fake::with(vec![(
            1,
            mail(
                "Compra aprobada",
                "Monto: CRC 1,234.50\r\nFecha: 10/11/2026\r\nTarjeta 4821 5566\r\nCuenta 98765432\r\n",
            ),
        )]);
        let text = |a: AnonOut| a.samples[0].text.clone();
        let a1 = text(anonymize_with(&e.st, &e.a, &f, samples(&[])).await.unwrap());
        let a2 = text(anonymize_with(&e.st, &e.a, &f, samples(&[])).await.unwrap());
        let b1 = text(anonymize_with(&e.st, &e.b, &f, samples(&[])).await.unwrap());
        assert_eq!(a1, a2, "same user, same preview");
        assert_ne!(a1, b1, "another user's seed gives other fakes");
        assert!(!a1.contains("98765432"));
        // what is sent is the preview, byte for byte
        generate_with(&e.st, &e.a, &f, samples(&[])).await.unwrap();
        let sent = seen.lock().unwrap().clone();
        let body: Value = serde_json::from_str(sent.split_once("\r\n\r\n").unwrap().1).unwrap();
        let user = body["messages"][1]["content"].as_str().unwrap().to_owned();
        assert!(user.contains(a1.trim_end()), "{user}");
        // the seed is sealed, never listed, never in a response
        let row = sqlx::query_scalar!(
            "SELECT ciphertext FROM secret WHERE owner_id = $1 AND kind = 'anonymize_seed'",
            e.a.id
        )
        .fetch_one(&e.su)
        .await
        .unwrap();
        assert!(row.len() >= 32);
        let (_, l) = e.req(&e.ca, Method::GET, "/api/me/secrets", None).await;
        assert!(!l.to_string().contains("anonymize_seed"));
        assert_eq!(
            anon_seed(&e.st, e.a.id).await.unwrap(),
            anon_seed(&e.st, e.a.id).await.unwrap()
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn samples_must_come_from_the_requested_sender(pool: PgPool) {
        let e = setup(pool).await;
        let other = format!("From: Alguien <x{}otro-sitio.test>\r\nSubject: Compra aprobada\r\n\r\nMonto: CRC 5.50\r\n", '@').into_bytes();
        let f = Fake::with(vec![(1, other)]);
        assert_eq!(
            err(anonymize_with(&e.st, &e.a, &f, samples(&[])).await),
            AppError::Validation("invalid_samples")
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn save_checks_privacy_with_the_marked_words(pool: PgPool) {
        let e = setup(pool).await;
        let f = Fake::with((1..=3).map(good).collect());
        let r = save_with(
            &e.st,
            &e.a,
            &f,
            PatternIn {
                pattern: pattern(),
                replaces: None,
                words: vec!["Comercio".into()],
            },
        )
        .await;
        assert_eq!(err(r), AppError::Validation("pattern_invalid"));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn regenerating_makes_the_old_failures_readable_again(pool: PgPool) {
        let e = setup(pool).await;
        let p = e.save(&e.a, (1..=3).map(good).collect()).await.unwrap();
        e.run(&e.a, &Fake::with(vec![bad(12)])).await;
        assert_eq!(e.stored(&e.a).await[0].2.as_deref(), Some("format_changed"));
        let f = Fake::with((1..=3).map(good).collect());
        save_with(
            &e.st,
            &e.a,
            &f,
            PatternIn {
                pattern: pattern(),
                replaces: Some(p.id),
                words: vec![],
            },
        )
        .await
        .unwrap();
        assert!(e.stored(&e.a).await.is_empty());
        e.run(&e.a, &Fake::with(vec![good(12)])).await;
        assert_eq!(e.stored(&e.a).await[0].1, "txn");
    }
}
