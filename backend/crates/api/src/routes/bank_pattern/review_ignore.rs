//! Private literal ignore rules derived from messages the owner can see in Review.
use super::{mail_err, mailbox_password, my_source, user_map};
use crate::{
    AppState,
    bank_import::{Fetch, Imap, store},
    db::as_user,
    error::{ApiJson, ApiPath, AppError},
    session::{AuthUser, SessionUser},
    state::fmt_local,
};
use axum::{Json, extract::State, http::header::CACHE_CONTROL};
use bank_mail::{
    anonymize::Map,
    parse,
    pattern::{self, PRIVATE_IGNORE_REASON, Pattern},
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use time::OffsetDateTime;
use utoipa::ToSchema;
use uuid::Uuid;

#[derive(Serialize, ToSchema)]
pub struct IgnoreMatch {
    id: Uuid,
    received: String,
}

#[derive(Serialize, ToSchema)]
pub struct IgnorePreview {
    domain: String,
    subject: String,
    /// The sender and subject belong to a built-in bank format: such mail is never ignored, it stays in Review.
    built_in_format: bool,
    matches: Vec<IgnoreMatch>,
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SaveIgnore {
    domain: String,
    subject: String,
    /// Only the rows shown in the preview. Empty saves the rule for future mail only.
    previewed_ids: Vec<Uuid>,
}

#[derive(Serialize, ToSchema)]
pub struct SavedIgnore {
    id: Uuid,
    disabled: bool,
    moved: u64,
}

struct Candidate {
    id: Uuid,
    x_gm_msgid: i64,
    internal_date: OffsetDateTime,
    eligible: bool,
}

async fn candidates(
    tx: &mut sqlx::PgConnection,
    source: Uuid,
    anchor: Uuid,
    only: Option<&[Uuid]>,
) -> Result<Vec<Candidate>, AppError> {
    Ok(sqlx::query_as!(
        Candidate,
        r#"WITH queue AS (
               SELECT id, x_gm_msgid, internal_date,
                      outcome = 'unparsed' AND template IS NULL AND booked_at IS NULL
                          AND entry_id IS NULL AND dismissed_at IS NULL AS eligible
               FROM inbound_message WHERE owner_id = pw_uid() AND source_id = $1
           )
           SELECT id AS "id!", x_gm_msgid AS "x_gm_msgid!", internal_date AS "internal_date!",
                  eligible AS "eligible!" FROM queue
           WHERE id = $2 OR (eligible AND ($3::uuid[] IS NULL OR id = ANY($3)))
           ORDER BY internal_date DESC, id"#,
        source,
        anchor,
        only as Option<&[Uuid]>
    )
    .fetch_all(tx)
    .await?)
}

async fn read_mails(
    st: &AppState,
    u: &AuthUser,
    source: &store::Source,
    fetch: &impl Fetch,
    rows: &[Candidate],
    anchor: &Candidate,
) -> Result<HashMap<u64, parse::Mail>, AppError> {
    if matches!(source.state.as_str(), "paused" | "disconnected") {
        return Err(AppError::Conflict("mail_unavailable"));
    }
    let ids: Vec<_> = rows.iter().map(|r| store::msg_id(r.x_gm_msgid)).collect();
    let password = mailbox_password(st, u.id).await?;
    let mut mails: HashMap<_, _> = fetch
        .review_mails(&source.address, &password, &ids, false)
        .await
        .map_err(mail_err)?
        .into_iter()
        .filter_map(|(id, raw)| Some((id, parse::decode(&raw).ok()?)))
        .collect();
    let original = mails
        .get(&store::msg_id(anchor.x_gm_msgid))
        .ok_or(AppError::Conflict("mail_unavailable"))?;
    // Some banks send notices and purchases with the same subject. Let the built-in parser see the body.
    if parse::may_have_built_in_match(original) {
        let ids: Vec<_> = mails
            .iter()
            .filter(|(_, m)| {
                m.from_domain == original.from_domain
                    && m.literal_subject == original.literal_subject
            })
            .map(|(&id, _)| id)
            .collect();
        let bodies = fetch
            .review_mails(&source.address, &password, &ids, true)
            .await
            .map_err(mail_err)?;
        for id in ids {
            mails.remove(&id);
            if let Some(m) = bodies.get(&id).and_then(|raw| parse::decode(raw).ok()) {
                mails.insert(id, m);
            }
        }
    }
    Ok(mails)
}

fn derive(
    mails: &HashMap<u64, parse::Mail>,
    row: &Candidate,
    map: &Map,
) -> Result<Pattern, AppError> {
    let mail = mails
        .get(&store::msg_id(row.x_gm_msgid))
        .ok_or(AppError::Conflict("mail_unavailable"))?;
    pattern::review_ignore(mail, map).map_err(|_| AppError::Validation("review_ignore_ineligible"))
}

pub(super) async fn preview_with(
    st: &AppState,
    u: &AuthUser,
    fetch: &impl Fetch,
    id: Uuid,
) -> Result<IgnorePreview, AppError> {
    if !st.rate_allowed(u.id, "review_ignore_preview", 20) {
        return Err(AppError::TooManyAttempts);
    }
    let mut tx = as_user(&st.pool, u.id).await?;
    let source = my_source(&mut tx).await?;
    let rows = candidates(&mut tx, source.id, id, None).await?;
    let anchor = rows
        .iter()
        .find(|r| r.id == id && r.eligible)
        .ok_or(AppError::NotFound)?;
    let map = user_map(&mut tx).await?;
    drop(tx);

    let mails = read_mails(st, u, &source, fetch, &rows, anchor).await?;
    let p = derive(&mails, anchor, &map)?;
    let matches = rows
        .iter()
        .filter(|r| {
            r.eligible
                && mails
                    .get(&store::msg_id(r.x_gm_msgid))
                    .is_some_and(|m| pattern::matches_review_ignore(&p, m))
        })
        .map(|r| IgnoreMatch {
            id: r.id,
            received: fmt_local(r.internal_date, &u.timezone),
        })
        .collect();
    let built_in_format = mails
        .get(&store::msg_id(anchor.x_gm_msgid))
        .is_some_and(parse::may_have_built_in_match);
    Ok(IgnorePreview {
        domain: p.domain,
        subject: p.exact_subject.ok_or(AppError::Internal)?,
        built_in_format,
        matches,
    })
}

pub(super) async fn save_with(
    st: &AppState,
    u: &AuthUser,
    fetch: &impl Fetch,
    id: Uuid,
    input: SaveIgnore,
) -> Result<SavedIgnore, AppError> {
    if !st.rate_allowed(u.id, "review_ignore_save", 20) {
        return Err(AppError::TooManyAttempts);
    }
    let mut tx = as_user(&st.pool, u.id).await?;
    let source = my_source(&mut tx).await?;
    let rows = candidates(&mut tx, source.id, id, Some(&input.previewed_ids)).await?;
    let anchor = rows.iter().find(|r| r.id == id).ok_or(AppError::NotFound)?;
    drop(tx);

    let mails = read_mails(st, u, &source, fetch, &rows, anchor).await?;
    let mut tx = as_user(&st.pool, u.id).await?;
    sqlx::query_scalar!(
        "SELECT id FROM mail_source WHERE id = $1 AND owner_id = pw_uid() AND address = $2
         AND state NOT IN ('paused', 'disconnected') FOR SHARE",
        source.id,
        source.address
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::Conflict("review_ignore_changed"))?;

    let map = user_map(&mut tx).await?;
    let p = derive(&mails, anchor, &map)?;
    let subject = p.exact_subject.as_deref().ok_or(AppError::Internal)?;
    if p.domain != input.domain || subject != input.subject {
        return Err(AppError::Conflict("review_ignore_changed"));
    }
    let value = serde_json::to_value(&p).map_err(|_| AppError::Internal)?;
    sqlx::query!(
        r#"INSERT INTO bank_pattern (domain, pattern, created_by)
           SELECT $1, $2, pw_uid() WHERE EXISTS (
               SELECT 1 FROM inbound_message WHERE owner_id = pw_uid() AND source_id = $3
                   AND id = $4 AND x_gm_msgid = $5 AND outcome = 'unparsed' AND template IS NULL
                   AND booked_at IS NULL AND entry_id IS NULL AND dismissed_at IS NULL
           ) ON CONFLICT DO NOTHING"#,
        p.domain,
        value,
        source.id,
        id,
        anchor.x_gm_msgid
    )
    .execute(&mut *tx)
    .await?;
    let rule = sqlx::query!(
        r#"SELECT id, disabled FROM bank_pattern
           WHERE created_by = pw_uid() AND domain = $1 AND pattern ? 'exact_subject'
             AND (pattern->>'exact_subject') COLLATE "C" = $2 FOR UPDATE"#,
        p.domain,
        subject
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::Conflict("review_ignore_changed"))?;

    let mut moved = 0;
    if !rule.disabled && !input.previewed_ids.is_empty() {
        let previewed: std::collections::HashSet<_> = input.previewed_ids.into_iter().collect();
        let (ids, gmail_ids): (Vec<_>, Vec<_>) = rows
            .iter()
            .filter(|r| {
                r.eligible
                    && previewed.contains(&r.id)
                    && mails.get(&store::msg_id(r.x_gm_msgid)).is_some_and(|m| {
                        pattern::matches_review_ignore(&p, m) && !parse::may_have_built_in_match(m)
                    })
            })
            .map(|r| (r.id, r.x_gm_msgid))
            .unzip();
        moved = sqlx::query!(
            r#"UPDATE inbound_message SET outcome = 'ignored', template = $1, reason = $2
               WHERE owner_id = pw_uid() AND source_id = $3
                 AND (id, x_gm_msgid) IN (SELECT * FROM unnest($4::uuid[], $5::bigint[]))
                 AND outcome = 'unparsed' AND template IS NULL AND booked_at IS NULL
                 AND entry_id IS NULL AND dismissed_at IS NULL"#,
            pattern::template_id(&p),
            PRIVATE_IGNORE_REASON,
            source.id,
            &ids,
            &gmail_ids
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
    }
    tx.commit().await?;
    Ok(SavedIgnore {
        id: rule.id,
        disabled: rule.disabled,
        moved,
    })
}

#[utoipa::path(get, path = "/review/bank/{id}/ignore-rule", params(("id" = Uuid, Path)), responses((status = 200, body = IgnorePreview)))]
pub async fn preview(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<impl axum::response::IntoResponse, AppError> {
    let out = preview_with(&st, &u, &Imap, id).await?;
    Ok(([(CACHE_CONTROL, "private, no-store")], Json(out)))
}

#[utoipa::path(post, path = "/review/bank/{id}/ignore-rule", params(("id" = Uuid, Path)), request_body = SaveIgnore, responses((status = 200, body = SavedIgnore)))]
pub async fn save(
    State(st): State<AppState>,
    SessionUser(u): SessionUser,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(input): ApiJson<SaveIgnore>,
) -> Result<Json<SavedIgnore>, AppError> {
    Ok(Json(save_with(&st, &u, &Imap, id, input).await?))
}
