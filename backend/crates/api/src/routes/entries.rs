//! Expenses and incomes: list, create (idempotent), update, delete, split.
//! Callers write with their own categories/tags; on a shared account the server maps them to
//! the owner's (`pw_map_category` / `pw_map_tags`) and answers through the read model, so an
//! editor only ever sees their own category back.

use super::{installments, rules};
use crate::{
    AppState,
    db::{as_user, as_user_snapshot},
    error::{ApiJson, ApiPath, ApiQuery, AppError},
    money::{self, Kind},
    recurrence::Freq,
    session::{AuthUser, Source, WriteUser},
    sharing::{self, Filter, RuleProjection, ViewEntry},
    state,
};
use axum::{Json, extract::State, http::StatusCode};
use rust_decimal::{Decimal, prelude::ToPrimitive};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use time::PrimitiveDateTime;
use uuid::Uuid;

#[derive(Serialize, Debug, utoipa::ToSchema)]
pub struct EntryOut {
    pub id: Uuid,
    pub account_id: Uuid,
    pub kind: String,
    pub amount: String,
    pub currency: String,
    pub occurred_at: String,
    pub when: String,
    pub time_known: bool,
    pub description: String,
    pub category: Option<CategoryRef>,
    pub tags: Vec<TagRef>,
    pub shared: bool,
    pub one_sided_transfer: bool,
    pub transfer_pair_id: Option<Uuid>,
    pub split_parent_id: Option<Uuid>,
    pub is_split_parent: bool,
    pub review_state: String,
    pub location: Option<LocationOut>,
    pub fx_override: Option<String>,
    pub created_by_me: bool,
    /// The creator's reminder, `dd/MM/yy HH:mm` in the caller's timezone.
    pub remind_at: Option<String>,
    /// `remind_at` as `YYYY-MM-DDTHH:MM` in the caller's timezone (the form's value).
    pub remind_local: Option<String>,
    /// `occurred_at` as `YYYY-MM-DDTHH:MM` in the caller's timezone (the form's value).
    pub occurred_local: String,
    /// `amount` in the caller's own default currency; null when no rate applies.
    pub amount_main: Option<String>,
    pub main_currency: String,
    /// A future-dated entry or an occurrence that has not been recorded.
    pub planned: bool,
    /// Set only on a preview of a recurring rule, which has no recorded entry to edit.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub projection: Option<RuleProjection>,
    /// `mcp:<token name>` when an agent wrote it.
    pub source: Option<String>,
    /// A card purchase in another currency than the account's: what the bank mail charged (`amount` is what the
    /// user confirmed in the account's currency).
    pub original_amount: Option<String>,
    pub original_currency: Option<String>,
    /// Set on an entry of an installment plan.
    pub installment: Option<InstallmentOut>,
    /// The recurring rule this entry is an occurrence of (planned by the rule or fulfilled by a bank movement).
    pub rule_id: Option<Uuid>,
    /// `YYYY-MM-DD`: the date of that occurrence.
    pub occurrence_date: Option<String>,
}

/// Computed from the plan's entries on every read, never stored in the description.
#[derive(Serialize, Debug, utoipa::ToSchema)]
pub struct InstallmentOut {
    pub plan_id: Uuid,
    /// k of `n`; 0 = the early-payoff entry.
    pub no: i32,
    pub n: i32,
    pub total: String,
    /// What is still owed once this cuota is paid.
    pub remaining_after: String,
    /// Cuotas paid so far; for the early-payoff entry (`no` 0) the k of its "Cancelación anticipada k/N" label.
    pub paid: i64,
}

#[derive(Serialize, Debug, utoipa::ToSchema)]
pub struct CategoryRef {
    pub id: Uuid,
    pub name: String,
    pub system: bool,
    pub original: Option<String>,
    pub owner: Option<String>,
}

#[derive(Serialize, Debug, utoipa::ToSchema)]
pub struct TagRef {
    pub id: Uuid,
    pub name: String,
}

/// Coordinates are numbers (not money); stored as NUMERIC(9,6).
#[derive(Serialize, Debug, utoipa::ToSchema)]
pub struct LocationOut {
    pub latitude: f64,
    pub longitude: f64,
    pub accuracy_m: Option<f32>,
}

impl EntryOut {
    /// `when` in the caller's timezone `tz`.
    pub(crate) fn new(v: ViewEntry, tz: &str, now: OffsetDateTime) -> Self {
        let when = if v.time_known {
            state::fmt_local(v.occurred_at, tz)
        } else {
            state::fmt_local_date(v.occurred_at, tz)
        };
        let location = v.latitude.zip(v.longitude).map(|(la, lo)| LocationOut {
            latitude: la.to_f64().unwrap_or_default(),
            longitude: lo.to_f64().unwrap_or_default(),
            accuracy_m: v.accuracy_m,
        });
        let planned = v.is_planned(now);
        EntryOut {
            id: v.id,
            account_id: v.account_id,
            kind: v.kind,
            amount: money::fmt(v.amount),
            currency: v.currency,
            occurred_at: crate::dates::rfc3339_si(v.occurred_at, true),
            when,
            time_known: v.time_known,
            description: v.description,
            category: v.category.map(|c| CategoryRef {
                id: c.id,
                name: c.name,
                system: c.system,
                original: c.original,
                owner: c.owner,
            }),
            tags: v
                .tags
                .into_iter()
                .map(|t| TagRef {
                    id: t.id,
                    name: t.name,
                })
                .collect(),
            shared: v.shared,
            one_sided_transfer: v.one_sided_transfer,
            transfer_pair_id: v.transfer_pair_id,
            split_parent_id: v.split_parent_id,
            is_split_parent: v.is_split_parent,
            review_state: v.review_state,
            location,
            fx_override: v.fx_override.map(|r| r.normalize().to_string()),
            created_by_me: v.created_by_me,
            remind_at: v.remind_at.map(|t| state::fmt_local(t, tz)),
            remind_local: v.remind_at.map(|t| state::fmt_local_input(t, tz)),
            occurred_local: state::fmt_local_input(v.occurred_at, tz),
            amount_main: v.amount_main.map(money::fmt),
            main_currency: v.main_currency,
            planned,
            projection: v.projection,
            source: v.source,
            original_amount: v.original.as_ref().map(|o| money::fmt(o.0)),
            original_currency: v.original.map(|o| o.1),
            rule_id: v.rule.map(|r| r.0),
            occurrence_date: v.rule.map(|r| r.1.to_string()),
            installment: v.installment.map(|i| InstallmentOut {
                plan_id: i.plan_id,
                no: i.no,
                n: i.n,
                total: money::fmt(i.total),
                remaining_after: money::fmt(i.remaining_after),
                paid: i.paid.into(),
            }),
        }
    }
}

/// These entries as the caller sees them, in `ids` order is not kept (time order).
pub(crate) async fn view(
    tx: &mut sqlx::PgConnection,
    ids: Vec<Uuid>,
    tz: &str,
) -> Result<Vec<EntryOut>, AppError> {
    let f = Filter {
        ids: Some(ids),
        ..Filter::default()
    };
    let now = OffsetDateTime::now_utc();
    Ok(sharing::entries_where(tx, &f)
        .await?
        .into_iter()
        .map(|v| EntryOut::new(v, tz, now))
        .collect())
}

pub(crate) async fn view_one(
    tx: &mut sqlx::PgConnection,
    id: Uuid,
    tz: &str,
) -> Result<EntryOut, AppError> {
    view(tx, vec![id], tz)
        .await?
        .pop()
        .ok_or(AppError::NotFound)
}

// ---- validation -------------------------------------------------------------------------

/// RFC 3339 with offset, or the form's local `YYYY-MM-DDTHH:MM` read in the caller's `tz`
/// (the browser never converts). DST overlap ⇒ the earlier instant; a skipped time ⇒ 400.
pub(crate) fn parse_time(s: &str, tz: &str) -> Result<OffsetDateTime, AppError> {
    if let Some(d) = crate::dates::parse_rfc3339(s) {
        return Ok(d);
    }
    PrimitiveDateTime::parse(
        s,
        time::macros::format_description!("[year]-[month]-[day]T[hour]:[minute]"),
    )
    .ok()
    .and_then(|t| state::local_to_utc(t, tz))
    .ok_or(AppError::Validation("invalid_date"))
}

/// A reminder must be in the future (the entry's own date may be past).
fn parse_remind(s: Option<&str>, tz: &str) -> Result<Option<OffsetDateTime>, AppError> {
    let Some(t) = s.map(|s| parse_time(s, tz)).transpose()? else {
        return Ok(None);
    };
    if t <= OffsetDateTime::now_utc() {
        return Err(AppError::Validation("remind_in_past"));
    }
    Ok(Some(t))
}

pub(crate) fn check_description(d: &str) -> Result<(), AppError> {
    // Postgres text can't hold NUL (22021).
    if d.chars().count() > 500 || d.contains('\0') {
        return Err(AppError::Validation("invalid_description"));
    }
    Ok(())
}

pub(crate) fn check_key(k: &str) -> Result<(), AppError> {
    if !(1..=100).contains(&k.chars().count()) || k.contains('\0') {
        return Err(AppError::Validation("invalid_idempotency_key"));
    }
    Ok(())
}

/// Planned (future-dated) and repeating entries are a `budgets:write` matter for tokens; sessions are unrestricted.
pub(crate) fn require_plan(u: &AuthUser) -> Result<(), AppError> {
    if u.session_id.is_none() && !u.scopes.iter().any(|s| s == "budgets:write") {
        return Err(AppError::ForbiddenCode("budgets_scope_required"));
    }
    Ok(())
}

fn check_review_state(r: &str) -> Result<(), AppError> {
    if !matches!(r, "none" | "unreviewed" | "guessed") {
        return Err(AppError::Validation("invalid_review_state"));
    }
    Ok(())
}

#[derive(Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct LocationIn {
    latitude: Option<Decimal>,
    longitude: Option<Decimal>,
    accuracy_m: Option<f32>,
}

type Loc = (Option<Decimal>, Option<Decimal>, Option<f32>);

/// Both coordinates or none (accuracy needs them), in range, rounded to 6 places as stored.
fn location(l: Option<&LocationIn>) -> Result<Loc, AppError> {
    let Some(l) = l else {
        return Ok((None, None, None));
    };
    let bad = AppError::Validation("invalid_location");
    let (lat, lon) = match (l.latitude, l.longitude) {
        (Some(a), Some(b)) => (a.round_dp(6), b.round_dp(6)),
        (None, None) if l.accuracy_m.is_some() => {
            return Err(AppError::Validation("accuracy_needs_location"));
        }
        (None, None) => return Err(bad),
        _ => return Err(AppError::Validation("location_pair")),
    };
    let ok = lat.abs() <= Decimal::from(90)
        && lon.abs() <= Decimal::from(180)
        && l.accuracy_m.is_none_or(|a| a.is_finite() && a >= 0.0);
    if !ok {
        return Err(bad);
    }
    Ok((Some(lat), Some(lon), l.accuracy_m))
}

// ---- lookups ----------------------------------------------------------------------------

/// The account's currency when the caller may write it; 404 not visible, 403 view only.
pub(crate) async fn writable_account(
    tx: &mut sqlx::PgConnection,
    acc: Uuid,
) -> Result<String, AppError> {
    let r = sqlx::query!(
        "SELECT pw_account_access(id) AS access, currency FROM account WHERE id = $1",
        acc
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;
    match r.access.as_deref() {
        Some("owner" | "edit") => Ok(r.currency),
        Some(_) => Err(AppError::Forbidden),
        None => Err(AppError::NotFound),
    }
}

pub(crate) struct Target {
    pub account_id: Uuid,
    pub kind: String,
    pub amount: Decimal,
    pub pair: Option<Uuid>,
    pub split_parent: Option<Uuid>,
    pub is_parent: bool,
    /// The caller owns the entry's account.
    pub owner: bool,
    /// There is a pair and the caller can write it.
    pub pair_writable: bool,
}

/// An entry the caller may write; 404 not visible, 403 visible but view only.
pub(crate) async fn writable_entry(
    tx: &mut sqlx::PgConnection,
    id: Uuid,
) -> Result<Target, AppError> {
    let r = sqlx::query!(
        r#"SELECT e.account_id, e.kind, e.amount, e.transfer_pair_id, e.split_parent_id,
                  EXISTS (SELECT 1 FROM entry c WHERE c.split_parent_id = e.id) AS "is_parent!",
                  pw_can_write(e.account_id) AS "w!",
                  pw_account_access(e.account_id) IS NOT DISTINCT FROM 'owner' AS "owner!",
                  pw_can_write(pw_entry_account(e.transfer_pair_id)) AS "pair_w!"
           FROM entry e WHERE e.id = $1"#,
        id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;
    if !r.w {
        return Err(AppError::Forbidden);
    }
    Ok(Target {
        account_id: r.account_id,
        kind: r.kind,
        amount: r.amount,
        pair: r.transfer_pair_id,
        split_parent: r.split_parent_id,
        is_parent: r.is_parent,
        owner: r.owner,
        pair_writable: r.pair_w,
    })
}

/// `writable_entry`, then row-locked and re-read: concurrent writes to a split parent (PUT
/// split, amount/date PATCH, unsplit) run one after the other and see each other's result.
/// The lock is a separate statement so a viewer still gets 403, not FOR UPDATE's empty 404.
pub(crate) async fn locked_entry(
    tx: &mut sqlx::PgConnection,
    id: Uuid,
) -> Result<Target, AppError> {
    writable_entry(tx, id).await?;
    sqlx::query!("SELECT 1 AS one FROM entry WHERE id = $1 FOR UPDATE", id)
        .fetch_optional(&mut *tx)
        .await?;
    writable_entry(tx, id).await
}

/// The entry already written with this key on this account (a retry). A key used by another
/// kind of write (entry vs transfer) is a 409, never a silent mix-up.
pub(crate) async fn existing(
    tx: &mut sqlx::PgConnection,
    acc: Uuid,
    key: &str,
    transfer: bool,
) -> Result<Option<Uuid>, AppError> {
    // Keys belong to the creating user: another member of a shared account reusing one writes their own row.
    let r = sqlx::query!(
        "SELECT id, kind FROM entry WHERE account_id = $1 AND idempotency_key = $2 AND created_by = pw_uid()",
        acc,
        key
    )
    .fetch_optional(&mut *tx)
    .await?;
    match r {
        Some(r) if (r.kind == "transfer") != transfer => {
            Err(AppError::Conflict("idempotency_key_reused"))
        }
        r => Ok(r.map(|r| r.id)),
    }
}

/// The caller's own category `mine` for an entry of `kind` in `acc`, as stored there:
/// (category id, foreign_category). No match in the owner's categories ⇒ the owner's Shared plus
/// the caller's name for it. Not the caller's own, or of another kind ⇒ 400 `invalid_category`.
pub(crate) async fn map_category(
    tx: &mut sqlx::PgConnection,
    acc: Uuid,
    mine: Uuid,
    kind: &str,
) -> Result<(Uuid, Option<String>), AppError> {
    let bad = AppError::Validation("invalid_category");
    let c = sqlx::query!(
        "SELECT name, kind, is_system FROM category WHERE id = $1 AND owner_id = pw_uid()",
        mine
    )
    .fetch_optional(&mut *tx)
    .await?
    .filter(|c| c.kind == kind)
    .ok_or(bad)?;
    // The owner's Shared is what the caller's own Shared maps to: comparing with it tells
    // "no match" without ever reading the owner's category rows.
    let m = sqlx::query!(
        r#"SELECT pw_map_category($1, $2) AS mapped,
                  pw_map_category($1, (SELECT id FROM category
                                       WHERE owner_id = pw_uid() AND is_system AND kind = $3)) AS shared"#,
        acc,
        mine,
        kind
    )
    .fetch_one(&mut *tx)
    .await?;
    let mapped = m.mapped.ok_or(AppError::Validation("invalid_category"))?;
    let foreign = (!c.is_system && m.shared == Some(mapped)).then_some(c.name);
    Ok((mapped, foreign))
}

/// The caller's own tags mapped to the account owner's by name; unmatched ones are dropped.
/// Any id that isn't the caller's own tag ⇒ 400 `invalid_tag`.
pub(crate) async fn map_tags(
    tx: &mut sqlx::PgConnection,
    acc: Uuid,
    mine: &[Uuid],
) -> Result<Vec<Uuid>, AppError> {
    let mut ids = mine.to_vec();
    ids.sort();
    ids.dedup();
    if ids.len() > 50 {
        return Err(AppError::Validation("invalid_tag"));
    }
    let own = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM tag WHERE id = ANY($1) AND owner_id = pw_uid()"#,
        &ids
    )
    .fetch_one(&mut *tx)
    .await?;
    if own != ids.len() as i64 {
        return Err(AppError::Validation("invalid_tag"));
    }
    Ok(sqlx::query_scalar!("SELECT pw_map_tags($1, $2)", acc, &ids)
        .fetch_one(&mut *tx)
        .await?
        .unwrap_or_default())
}

/// Replaces the entry's tags the caller can see (theirs, or the owner's ones matching their
/// tag names) with `tags`; the owner's other tags stay.
pub(crate) async fn set_tags(
    tx: &mut sqlx::PgConnection,
    entry: Uuid,
    acc: Uuid,
    tags: &[Uuid],
) -> Result<(), AppError> {
    sqlx::query!(
        "DELETE FROM entry_tag WHERE entry_id = $1
           AND tag_id = ANY(pw_map_tags($2, ARRAY(SELECT id FROM tag WHERE owner_id = pw_uid())))",
        entry,
        acc
    )
    .execute(&mut *tx)
    .await?;
    add_tags(tx, entry, tags).await
}

async fn add_tags(tx: &mut sqlx::PgConnection, entry: Uuid, tags: &[Uuid]) -> Result<(), AppError> {
    sqlx::query!(
        "INSERT INTO entry_tag (entry_id, tag_id) SELECT $1, unnest($2::uuid[]) ON CONFLICT DO NOTHING",
        entry,
        tags
    )
    .execute(&mut *tx)
    .await?;
    Ok(())
}

// ---- routes -----------------------------------------------------------------------------

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ListQuery {
    from: Option<String>,
    to: Option<String>,
    month: Option<String>,
    account: Option<Uuid>,
    /// Comma-separated account ids to leave out.
    exclude: Option<String>,
    /// Include planned incomes and expenses. When omitted, return recorded entries regardless of date.
    include_planned: Option<bool>,
}

/// `exclude=<uuid>,<uuid>`; a bad id is a 400. Absent = the caller's switched-off accounts
/// (`app_user.hidden_accounts`); present but empty = none. `tx` must come from `db::as_user`.
pub(crate) async fn parse_exclude(
    tx: &mut sqlx::PgConnection,
    s: Option<&str>,
) -> Result<Option<Vec<Uuid>>, AppError> {
    let Some(s) = s else {
        let h = sqlx::query_scalar!(
            r#"SELECT hidden_accounts AS "h!" FROM app_user WHERE id = pw_uid()"#
        )
        .fetch_one(&mut *tx)
        .await?;
        return Ok(Some(h).filter(|h| !h.is_empty()));
    };
    if s.is_empty() {
        return Ok(None);
    }
    s.split(',')
        .map(|i| i.parse().map_err(|_| AppError::Validation("bad_request")))
        .collect::<Result<_, _>>()
        .map(Some)
}

/// An account asked for by id is shown even when the user switched it off.
async fn default_exclude(
    tx: &mut sqlx::PgConnection,
    q: &ListQuery,
) -> Result<Option<Vec<Uuid>>, AppError> {
    match (q.account, &q.exclude) {
        (Some(_), None) => Ok(None),
        _ => parse_exclude(tx, q.exclude.as_deref()).await,
    }
}

/// RFC 3339, or `YYYY-MM-DD` = start of that day in the caller's timezone.
pub(crate) fn bound(s: &str, tz: &str) -> Result<OffsetDateTime, AppError> {
    match crate::dates::try_parse_iso(s) {
        Ok(d) if s.len() == 10 => {
            state::local_midnight(d, tz).ok_or(AppError::Validation("invalid_date"))
        }
        _ => parse_time(s, tz),
    }
}

/// `month` (the financial period starting in `YYYY-MM`) or `from`+`to` (not both) ⇒ the
/// half-open UTC range, at most 400 days.
pub(crate) fn range(
    month: Option<&str>,
    from: Option<&str>,
    to: Option<&str>,
    tz: &str,
    start_day: u32,
) -> Result<(OffsetDateTime, OffsetDateTime), AppError> {
    let (from, to) = match (month, from, to) {
        (Some(m), None, None) => crate::period::month_range(m, start_day, tz)?,
        (Some(_), _, _) => return Err(AppError::Validation("bad_request")),
        (None, Some(from), Some(to)) => (bound(from, tz)?, bound(to, tz)?),
        _ => return Err(AppError::Validation("range_required")),
    };
    if to <= from {
        return Err(AppError::Validation("invalid_range"));
    }
    if to - from > time::Duration::days(400) {
        return Err(AppError::Validation("range_too_large"));
    }
    Ok((from, to))
}

/// `GET /api/entries?month=YYYY-MM` (the financial month starting then) or `?from&to` (not both) `[&account]`: half-open range,
/// at most 400 days.
#[utoipa::path(get, path = "/entries", params(ListQuery), responses((status = 200, body = Vec<EntryOut>)))]
pub async fn list(
    State(st): State<AppState>,
    u: AuthUser,
    ApiQuery(q): ApiQuery<ListQuery>,
) -> Result<Json<Vec<EntryOut>>, AppError> {
    let (from, to) = range(
        q.month.as_deref(),
        q.from.as_deref(),
        q.to.as_deref(),
        &u.timezone,
        u.month_start_day,
    )?;
    let mut tx = as_user_snapshot(&st.pool, u.id).await?;
    let exclude = default_exclude(&mut tx, &q).await?;
    if let Some(acc) = q.account {
        sqlx::query_scalar!("SELECT pw_account_access($1)", acc)
            .fetch_one(&mut *tx)
            .await?
            .ok_or(AppError::NotFound)?;
    }
    let f = Filter {
        from: Some(from),
        to: Some(to),
        account: q.account,
        exclude,
        ..Filter::default()
    };
    let now = OffsetDateTime::now_utc();
    let v = super::planned_entries::load(&mut tx, &f, now, q.include_planned).await?;
    tx.commit().await?;
    Ok(Json(
        v.into_iter()
            .map(|e| EntryOut::new(e, &u.timezone, now))
            .collect(),
    ))
}

/// `GET /api/entries/{id}`: one entry, for links that point outside the listed period.
#[utoipa::path(get, path = "/entries/{id}", params(("id" = Uuid, Path)), responses((status = 200, body = EntryOut)))]
pub async fn get_one(
    State(st): State<AppState>,
    u: AuthUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<EntryOut>, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    let e = view_one(&mut tx, id, &u.timezone).await?;
    tx.commit().await?;
    Ok(Json(e))
}

/// A rule occurrence not created yet (the job makes the entry on its day); the lists show it as planned.
#[derive(Serialize, utoipa::ToSchema)]
pub struct ProjectedOut {
    pub rule_id: Uuid,
    pub account_id: Uuid,
    /// Local date `YYYY-MM-DD`.
    pub date: String,
    /// `expense` or `income`.
    pub kind: String,
    /// Positive magnitude in `currency`.
    pub amount: String,
    pub currency: String,
    pub description: String,
    pub category_id: Option<Uuid>,
    pub freq: crate::recurrence::Freq,
    pub variable: bool,
}

/// `GET /api/entries/projected`: same query as the list; the rule occurrences in the range that
/// have no entry yet. Never counted in balances or totals.
#[utoipa::path(get, path = "/entries/projected", params(ListQuery), responses((status = 200, body = Vec<ProjectedOut>)))]
pub async fn projected(
    State(st): State<AppState>,
    u: AuthUser,
    ApiQuery(q): ApiQuery<ListQuery>,
) -> Result<Json<Vec<ProjectedOut>>, AppError> {
    let (from, to) = range(
        q.month.as_deref(),
        q.from.as_deref(),
        q.to.as_deref(),
        &u.timezone,
        u.month_start_day,
    )?;
    let mut tx = as_user(&st.pool, u.id).await?;
    let exclude = default_exclude(&mut tx, &q).await?;
    if let Some(acc) = q.account {
        sqlx::query_scalar!("SELECT pw_account_access($1)", acc)
            .fetch_one(&mut *tx)
            .await?
            .ok_or(AppError::NotFound)?;
    }
    let occs =
        super::planning::occurrences_in_range(&mut tx, exclude.as_deref(), q.account, from, to)
            .await?;
    tx.commit().await?;
    let mut out: Vec<_> = occs
        .into_iter()
        // transfers have no row in the month lists; Planificación shows them
        .filter(|o| o.kind != "transfer")
        .map(|o| ProjectedOut {
            rule_id: o.rule_id,
            account_id: o.account_id,
            date: state::local_date(o.scheduled_at, &u.timezone).to_string(),
            kind: o.kind,
            amount: money::fmt2(o.amount),
            currency: o.currency,
            description: o.description,
            category_id: o.category_id,
            freq: o.freq,
            variable: o.variable,
        })
        .collect();
    out.sort_by(|a, b| a.date.cmp(&b.date));
    Ok(Json(out))
}

fn yes() -> bool {
    true
}

#[derive(Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct EntryIn {
    pub account_id: Uuid,
    pub kind: Kind,
    pub amount: String,
    pub occurred_at: String,
    #[serde(default = "yes")]
    pub time_known: bool,
    #[serde(default)]
    pub description: String,
    pub category_id: Option<Uuid>,
    #[serde(default)]
    pub tag_ids: Vec<Uuid>,
    pub location: Option<LocationIn>,
    pub fx_override: Option<String>,
    /// Local `YYYY-MM-DDTHH:MM` or RFC 3339; must be in the future.
    pub remind_at: Option<String>,
    /// Makes this entry the first occurrence of a new recurring rule (anchor = its local date).
    pub repeat: Option<RepeatIn>,
    /// Pay the expense in N monthly cuotas (2-60, 0 %): `amount` is the purchase total, this entry is cuota 1.
    pub installments: Option<i32>,
    pub commission: Option<installments::Commission>,
    /// What was charged, in another currency than the account's (`amount` stays in the account's, calculated or
    /// corrected by the client). Both or neither; not with `repeat` or `installments`.
    pub original_amount: Option<String>,
    pub original_currency: Option<String>,
    pub idempotency_key: String,
}

#[derive(Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RepeatIn {
    pub freq: Freq,
    #[serde(default = "one")]
    pub interval: i32,
    /// `YYYY-MM-DD`, inclusive.
    pub end_date: Option<String>,
    /// The next occurrences copy the amount of the latest one, and arrive unreviewed.
    #[serde(default)]
    pub variable: bool,
}

fn one() -> i32 {
    1
}

/// The charged amount and currency of an entry in another currency than its account's: both or neither, a
/// positive amount, a supported currency other than the account's.
fn original_pair(
    amount: Option<&str>,
    currency: Option<&str>,
    account_currency: &str,
) -> Result<Option<(Decimal, String)>, AppError> {
    match (amount, currency) {
        (None, None) => Ok(None),
        (Some(a), Some(c)) => {
            let a = money::parse_amount(a)?;
            if !money::CURRENCIES.contains(&c) {
                return Err(AppError::Validation("invalid_currency"));
            }
            if c == account_currency {
                return Err(AppError::Validation("original_same_currency"));
            }
            Ok(Some((a, c.to_string())))
        }
        _ => Err(AppError::Validation("original_incomplete")),
    }
}

/// `POST /api/entries`: 201 new, 200 the entry already written with this key (a retry).
#[utoipa::path(post, path = "/entries", request_body = EntryIn, responses((status = 201, body = EntryOut), (status = 200, description = "Retry: the entry already written with this idempotency key", body = EntryOut)))]
pub async fn create(
    State(st): State<AppState>,
    WriteUser(u): WriteUser,
    Source(source): Source,
    ApiJson(r): ApiJson<EntryIn>,
) -> Result<(StatusCode, Json<EntryOut>), AppError> {
    let amount = money::signed(r.kind, money::parse_amount(&r.amount)?);
    let at = parse_time(&r.occurred_at, &u.timezone)?;
    let remind = parse_remind(r.remind_at.as_deref(), &u.timezone)?;
    check_description(&r.description)?;
    check_key(&r.idempotency_key)?;
    if r.repeat.is_some() || at > OffsetDateTime::now_utc() {
        require_plan(&u)?;
    }
    if let Some(n) = r.installments {
        // The later cuotas are planned entries.
        require_plan(&u)?;
        installments::check_n(n)?;
        if r.kind != Kind::Expense || r.repeat.is_some() {
            return Err(AppError::Validation("installments_expense_only"));
        }
    } else if r.commission.is_some() {
        return Err(AppError::Validation("invalid_installments"));
    }
    let (lat, lon, accuracy) = location(r.location.as_ref())?;
    let rate = r
        .fx_override
        .as_deref()
        .map(money::parse_rate)
        .transpose()?;
    let repeat = match &r.repeat {
        Some(p) => {
            let anchor = state::local_date(at, &u.timezone);
            let end = p.end_date.as_deref().map(rules::parse_day).transpose()?;
            rules::check_schedule(p.interval, anchor, end)?;
            Some((anchor, end))
        }
        None => None,
    };
    let mut tx = as_user(&st.pool, u.id).await?;
    let currency = writable_account(&mut tx, r.account_id).await?;
    let original = original_pair(
        r.original_amount.as_deref(),
        r.original_currency.as_deref(),
        &currency,
    )?;
    // Cuotas and recurring entries stay in the account's currency.
    if original.is_some() && (r.repeat.is_some() || r.installments.is_some()) {
        return Err(AppError::Validation("original_not_supported"));
    }
    if let Some(id) = existing(&mut tx, r.account_id, &r.idempotency_key, false).await? {
        let out = view_one(&mut tx, id, &u.timezone).await?;
        tx.commit().await?;
        return Ok((StatusCode::OK, Json(out)));
    }
    let (cat, foreign) = match r.category_id {
        Some(c) => {
            let (id, f) = map_category(&mut tx, r.account_id, c, r.kind.as_str()).await?;
            (Some(id), f)
        }
        None => (None, None),
    };
    let tags = map_tags(&mut tx, r.account_id, &r.tag_ids).await?;
    // A racing retry with the same key waits for the first insert, then inserts nothing.
    let id = sqlx::query_scalar!(
        "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, time_known, description,
                            category_id, foreign_category, latitude, longitude, accuracy_m,
                            fx_override, idempotency_key, created_by, remind_at, source,
                            original_amount, original_currency)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19)
         ON CONFLICT (account_id, created_by, idempotency_key) WHERE idempotency_key IS NOT NULL DO NOTHING
         RETURNING id",
        r.account_id,
        r.kind.as_str(),
        amount,
        currency,
        at,
        r.time_known,
        r.description,
        cat,
        foreign,
        lat,
        lon,
        accuracy,
        rate,
        r.idempotency_key,
        u.id,
        remind,
        source,
        original.as_ref().map(|o| o.0),
        original.as_ref().map(|o| o.1.as_str())
    )
    .fetch_optional(&mut *tx)
    .await?;
    let (status, id) = match id {
        Some(id) => {
            add_tags(&mut tx, id, &tags).await?;
            if let Some(n) = r.installments {
                installments::attach(
                    &mut tx,
                    &u,
                    id,
                    n,
                    None,
                    &r.idempotency_key,
                    r.commission.as_ref(),
                )
                .await?
                .ok_or(AppError::Conflict("idempotency_key_reused"))?;
            }
            if let (Some(p), Some((anchor, end_date))) = (&r.repeat, repeat) {
                let rule = rules::insert_rule(
                    &mut tx,
                    &rules::NewRule {
                        account_id: r.account_id,
                        kind: r.kind.into(),
                        to_account_id: None,
                        amount: amount.abs(),
                        currency: currency.clone(),
                        category_id: cat,
                        tag_ids: tags.clone(),
                        description: r.description.clone(),
                        variable: p.variable,
                        freq: p.freq,
                        interval: p.interval,
                        anchor,
                        end_date,
                        idempotency_key: None,
                    },
                )
                .await?;
                sqlx::query!(
                    "UPDATE entry SET rule_id = $2, occurrence_date = $3 WHERE id = $1",
                    id,
                    rule,
                    anchor
                )
                .execute(&mut *tx)
                .await?;
            }
            (StatusCode::CREATED, id)
        }
        None => (
            StatusCode::OK,
            existing(&mut tx, r.account_id, &r.idempotency_key, false)
                .await?
                .ok_or(AppError::Internal)?,
        ),
    };
    let out = view_one(&mut tx, id, &u.timezone).await?;
    tx.commit().await?;
    if status == StatusCode::CREATED {
        crate::notify::entry::announce(&st, u.id, id, r.installments).await;
    }
    Ok((status, Json(out)))
}

#[derive(Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct EntryPatch {
    #[serde(default, deserialize_with = "crate::util::double_option")]
    amount: Option<Option<String>>,
    #[serde(default, deserialize_with = "crate::util::double_option")]
    occurred_at: Option<Option<String>>,
    #[serde(default, deserialize_with = "crate::util::double_option")]
    time_known: Option<Option<bool>>,
    #[serde(default, deserialize_with = "crate::util::double_option")]
    description: Option<Option<String>>,
    /// `null` clears the category.
    #[serde(default, deserialize_with = "crate::util::double_option")]
    category_id: Option<Option<Uuid>>,
    #[serde(default, deserialize_with = "crate::util::double_option")]
    tag_ids: Option<Option<Vec<Uuid>>>,
    /// `null` clears the location.
    #[serde(default, deserialize_with = "crate::util::double_option")]
    location: Option<Option<LocationIn>>,
    #[serde(default, deserialize_with = "crate::util::double_option")]
    review_state: Option<Option<String>>,
    /// `null` clears the reminder; a new value must be in the future.
    #[serde(default, deserialize_with = "crate::util::double_option")]
    remind_at: Option<Option<String>>,
    /// "Aplicar siempre": also teach the bank-import rule merchant -> this entry's category and tags. Only an entry
    /// of the caller's own bank import qualifies (else 400 `not_bank_entry`).
    #[serde(default)]
    apply_always: bool,
    /// Both set, or both `null` to clear. Only a plain expense or income (no split, cuota or recurring rule).
    #[serde(default, deserialize_with = "crate::util::double_option")]
    original_amount: Option<Option<String>>,
    #[serde(default, deserialize_with = "crate::util::double_option")]
    original_currency: Option<Option<String>>,
    /// Moves the entry to another account of the same owner and currency. Not for transfers, installment
    /// entries, split parents/parts and (400 `not_movable`), occurrences the rule still owes (400 `rule_occurrence`); a past occurrence's rule link is dropped (the rule lives in
    /// the old account).
    account_id: Option<Uuid>,
}

pub(crate) fn entry_kind(k: &str) -> Option<Kind> {
    match k {
        "expense" => Some(Kind::Expense),
        "income" => Some(Kind::Income),
        _ => None,
    }
}

/// `PATCH /api/entries/{id}`: expenses and incomes only; split parts change through PUT split.
#[utoipa::path(patch, path = "/entries/{id}", params(("id" = Uuid, Path)), request_body = EntryPatch, responses((status = 200, body = EntryOut)))]
pub async fn update(
    State(st): State<AppState>,
    WriteUser(u): WriteUser,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(r): ApiJson<EntryPatch>,
) -> Result<Json<EntryOut>, AppError> {
    use crate::util::present;
    let amount = present(r.amount)?
        .as_deref()
        .map(money::parse_amount)
        .transpose()?;
    let at = present(r.occurred_at)?
        .as_deref()
        .map(|s| parse_time(s, &u.timezone))
        .transpose()?;
    if at.is_some_and(|a| a > OffsetDateTime::now_utc()) {
        require_plan(&u)?;
    }
    let time_known = present(r.time_known)?;
    let description = present(r.description)?;
    description.as_deref().map(check_description).transpose()?;
    let tag_ids = present(r.tag_ids)?;
    let review_state = present(r.review_state)?;
    review_state
        .as_deref()
        .map(check_review_state)
        .transpose()?;
    let mut set_remind = r.remind_at.is_some();
    let remind = r
        .remind_at
        .as_ref()
        .and_then(|v| v.as_deref())
        .map(|s| parse_time(s, &u.timezone))
        .transpose()?;
    let set_location = r.location.is_some();
    let (lat, lon, accuracy) = location(r.location.as_ref().and_then(|l| l.as_ref()))?;

    let mut tx = as_user(&st.pool, u.id).await?;
    let t = locked_entry(&mut tx, id).await?;
    let moving = r.account_id.filter(|a| *a != t.account_id);
    if let Some(target) = moving {
        // An occurrence the job has not passed yet is still owed by the rule: unlinked, it would be made again in the
        // old account (a duplicate), so it changes account on the recurrence instead.
        let e = sqlx::query!(
            r#"SELECT e.installment_plan_id, e.currency AS "currency!",
                      EXISTS (SELECT 1 FROM recurrence_rule r WHERE r.id = e.rule_id
                              AND (r.done_through IS NULL OR e.occurrence_date > r.done_through)) AS "owed!"
               FROM entry e WHERE e.id = $1"#,
            id
        )
        .fetch_one(&mut *tx)
        .await?;
        if t.kind == "transfer"
            || t.split_parent.is_some()
            || t.is_parent
            || e.installment_plan_id.is_some()
        {
            return Err(AppError::Validation("not_movable"));
        }
        if e.owed {
            return Err(AppError::Validation("rule_occurrence"));
        }
        if writable_account(&mut tx, target).await? != e.currency {
            return Err(AppError::Validation("currency_mismatch"));
        }
        // Categories and tags belong to the account owner (the DB trigger also refuses a cross-owner move).
        let same_owner = sqlx::query_scalar!(
            r#"SELECT (SELECT owner_id FROM account WHERE id = $1) = (SELECT owner_id FROM account WHERE id = $2) AS "same!""#,
            t.account_id,
            target
        )
        .fetch_one(&mut *tx)
        .await?;
        if !same_owner {
            return Err(AppError::Validation("different_owner"));
        }
    }
    if t.kind == "transfer" {
        return Err(AppError::Conflict("use_transfer_endpoint"));
    }
    let kind = entry_kind(&t.kind).ok_or(AppError::Conflict("not_editable"))?;
    if t.split_parent.is_some() {
        return Err(AppError::Conflict("split_part"));
    }
    if amount.is_some() && t.is_parent {
        return Err(AppError::Conflict("split_parent"));
    }
    let set_original = r.original_amount.is_some() || r.original_currency.is_some();
    let original = if set_original {
        if r.original_amount.is_some() != r.original_currency.is_some() {
            return Err(AppError::Validation("original_incomplete"));
        }
        let e = sqlx::query!(
            r#"SELECT currency AS "currency!", installment_plan_id, rule_id FROM entry WHERE id = $1"#,
            id
        )
        .fetch_one(&mut *tx)
        .await?;
        let o = original_pair(
            r.original_amount.as_ref().and_then(|v| v.as_deref()),
            r.original_currency.as_ref().and_then(|v| v.as_deref()),
            &e.currency,
        )?;
        if o.is_some() && (t.is_parent || e.installment_plan_id.is_some() || e.rule_id.is_some()) {
            return Err(AppError::Validation("original_not_supported"));
        }
        o
    } else {
        None
    };
    if set_remind {
        let cur = sqlx::query!(
            r#"SELECT remind_at, created_by IS NOT DISTINCT FROM pw_uid() AS "mine!" FROM entry WHERE id = $1"#,
            id
        )
        .fetch_one(&mut *tx)
        .await?;
        if !cur.mine {
            // Non-creators see null, so their form may resend it: a no-op, not an error.
            if remind.is_some() {
                return Err(AppError::Validation("remind_not_creator"));
            }
            set_remind = false;
        } else if let Some(rt) = remind.filter(|t| *t <= OffsetDateTime::now_utc())
            && cur.remind_at != Some(rt)
        {
            // Unchanged past value is accepted: a form resends it after the reminder fired.
            return Err(AppError::Validation("remind_in_past"));
        }
    }
    let (set_cat, cat, foreign) = match r.category_id {
        Some(Some(c)) => {
            let (id, f) = map_category(&mut tx, t.account_id, c, kind.as_str()).await?;
            (true, Some(id), f)
        }
        Some(None) => (true, None, None),
        None => (false, None, None),
    };
    let old_cat = sqlx::query_scalar!("SELECT category_id FROM entry WHERE id = $1", id)
        .fetch_one(&mut *tx)
        .await?;
    sqlx::query!(
        "UPDATE entry SET amount = COALESCE($2, amount), occurred_at = COALESCE($3, occurred_at),
                time_known = COALESCE($4, time_known), description = COALESCE($5, description),
                category_id = CASE WHEN $6 THEN $7 ELSE category_id END,
                foreign_category = CASE WHEN $6 THEN $8 ELSE foreign_category END,
                latitude = CASE WHEN $9 THEN $10 ELSE latitude END,
                longitude = CASE WHEN $9 THEN $11 ELSE longitude END,
                accuracy_m = CASE WHEN $9 THEN $12 ELSE accuracy_m END,
                review_state = COALESCE($13, CASE WHEN rule_id IS NOT NULL AND review_state = 'unreviewed' THEN 'none' ELSE review_state END),
                reminded_at = CASE WHEN $14 AND $15 IS DISTINCT FROM remind_at THEN NULL ELSE reminded_at END,
                remind_at = CASE WHEN $14 THEN $15 ELSE remind_at END,
                account_id = COALESCE($16, account_id),
                rule_id = CASE WHEN $16::uuid IS NOT NULL THEN NULL ELSE rule_id END,
                occurrence_date = CASE WHEN $16::uuid IS NOT NULL THEN NULL ELSE occurrence_date END,
                original_amount = CASE WHEN $17 THEN $18 ELSE original_amount END,
                original_currency = CASE WHEN $17 THEN $19 ELSE original_currency END
         WHERE id = $1",
        id,
        amount.map(|a| money::signed(kind, a)),
        at,
        time_known,
        description,
        set_cat,
        cat,
        foreign,
        set_location,
        lat,
        lon,
        accuracy,
        review_state,
        set_remind,
        remind,
        moving,
        set_original,
        original.as_ref().map(|o| o.0),
        original.as_ref().map(|o| o.1.as_str())
    )
    .execute(&mut *tx)
    .await?;
    if set_cat && old_cat != cat {
        // A cuota's new category also goes to the plan's later cuotas (not the paid ones, nor the payoff entry).
        sqlx::query!(
            "UPDATE entry x SET category_id = $2, foreign_category = $3
             FROM entry me
             WHERE me.id = $1 AND me.installment_no >= 1 AND x.installment_plan_id = me.installment_plan_id
               AND x.installment_no > me.installment_no",
            id,
            cat,
            foreign
        )
        .execute(&mut *tx)
        .await?;
    }
    if t.is_parent && (at.is_some() || time_known.is_some()) {
        // Parts are dated like their parent (reports count parts, not the parent).
        sqlx::query!(
            "UPDATE entry SET occurred_at = COALESCE($2, occurred_at), time_known = COALESCE($3, time_known)
             WHERE split_parent_id = $1",
            id,
            at,
            time_known
        )
        .execute(&mut *tx)
        .await?;
    }
    if let Some(ids) = tag_ids {
        let tags = map_tags(&mut tx, t.account_id, &ids).await?;
        set_tags(&mut tx, id, t.account_id, &tags).await?;
    }
    if r.apply_always {
        super::bank_import::learn_rule(&mut tx, id).await?;
    }
    let out = view_one(&mut tx, id, &u.timezone).await?;
    tx.commit().await?;
    Ok(Json(out))
}

/// `POST /api/entries/{id}/unlink-rule`: the entry stops being its recurring rule's occurrence and stays a plain
/// entry. If a bank movement had fulfilled an occurrence whose date the job already passed, the job's occurrence is
/// made again, so it is pending as before the link (later dates the job still makes itself). No rule: nothing to do.
#[utoipa::path(post, path = "/entries/{id}/unlink-rule", params(("id" = Uuid, Path)), responses((status = 200, body = EntryOut)))]
pub async fn unlink_rule(
    State(st): State<AppState>,
    WriteUser(u): WriteUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<EntryOut>, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    writable_entry(&mut tx, id).await?;
    let r = sqlx::query!(
        r#"SELECT e.rule_id, e.occurrence_date, e.inbound_message_id IS NOT NULL AS "bank!", r.done_through
           FROM entry e LEFT JOIN recurrence_rule r ON r.id = e.rule_id WHERE e.id = $1 FOR UPDATE OF e"#,
        id
    )
    .fetch_one(&mut *tx)
    .await?;
    if let (Some(rule), Some(day)) = (r.rule_id, r.occurrence_date) {
        sqlx::query!(
            "UPDATE entry SET rule_id = NULL, occurrence_date = NULL WHERE id = $1",
            id
        )
        .execute(&mut *tx)
        .await?;
        if r.bank && r.done_through.is_some_and(|d| d >= day) {
            crate::notify::triggers::make_occurrence(&mut tx, rule, day, &u.timezone).await?;
        }
    }
    let out = view_one(&mut tx, id, &u.timezone).await?;
    tx.commit().await?;
    Ok(Json(out))
}

/// `DELETE /api/entries/{id}`: a transfer leg takes its pair along. A pair the caller can't
/// write stays, one-sided, only when the caller owns this leg's account (else 403); a split
/// parent takes its parts; a part alone ⇒ 409.
#[utoipa::path(delete, path = "/entries/{id}", params(("id" = Uuid, Path)), responses((status = 200, body = super::OkOut)))]
pub async fn delete(
    State(st): State<AppState>,
    WriteUser(u): WriteUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<super::OkOut>, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    // Both legs are locked in id order (two deletes from opposite legs must not deadlock), and a conversion to a
    // transfer running at the same time must finish first: the pair is read again once the lock is held.
    let mut t = writable_entry(&mut tx, id).await?;
    for _ in 0..2 {
        let ids: Vec<Uuid> = std::iter::once(id).chain(t.pair).collect();
        sqlx::query!(
            "SELECT id FROM entry WHERE id = ANY($1) ORDER BY id FOR UPDATE",
            &ids
        )
        .fetch_all(&mut *tx)
        .await?;
        let again = writable_entry(&mut tx, id).await?;
        let settled = again.pair == t.pair;
        t = again;
        if settled {
            break;
        }
    }
    if t.split_parent.is_some() {
        return Err(AppError::Conflict("split_part"));
    }
    // Cuotas and the payoff entry belong to their plan: deleting one alone would break its sums (or strand a payoff).
    if sqlx::query_scalar!("SELECT installment_plan_id FROM entry WHERE id = $1", id)
        .fetch_one(&mut *tx)
        .await?
        .is_some()
    {
        return Err(AppError::Conflict("installment_use_plan"));
    }
    // The account owner may always drop their side; an editor never leaves a half behind.
    if t.pair.is_some() && !t.pair_writable && !t.owner {
        return Err(AppError::ForbiddenCode("pair_not_writable"));
    }
    // RLS (entry_delete) leaves out a pair the caller can't write.
    let ids: Vec<Uuid> = std::iter::once(id).chain(t.pair).collect();
    sqlx::query!("DELETE FROM entry WHERE id = ANY($1)", &ids)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(super::ok())
}

#[derive(Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SplitIn {
    parts: Vec<PartIn>,
}

#[derive(Deserialize, utoipa::ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PartIn {
    amount: String,
    category_id: Option<Uuid>,
    #[serde(default)]
    description: String,
    /// Absent ⇒ the parent's tags; given ⇒ these (the caller's own, mapped like an entry's).
    tag_ids: Option<Vec<Uuid>>,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct SplitOut {
    #[serde(flatten)]
    entry: EntryOut,
    parts: Vec<EntryOut>,
}

/// An expense or income that may be split (or unsplit): not a part itself.
async fn split_target(tx: &mut sqlx::PgConnection, id: Uuid) -> Result<(Target, Kind), AppError> {
    let t = locked_entry(tx, id).await?;
    if t.split_parent.is_some() {
        return Err(AppError::Conflict("split_part"));
    }
    let kind = entry_kind(&t.kind).ok_or(AppError::Conflict("not_splittable"))?;
    Ok((t, kind))
}

/// `PUT /api/entries/{id}/split`: replaces all parts (2–20, summing to the parent). Parts take
/// the parent's account, kind and date; each has its own category, mapped like an entry's.
#[utoipa::path(put, path = "/entries/{id}/split", params(("id" = Uuid, Path)), request_body = SplitIn, responses((status = 200, body = SplitOut)))]
pub async fn put_split(
    State(st): State<AppState>,
    WriteUser(u): WriteUser,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(r): ApiJson<SplitIn>,
) -> Result<Json<SplitOut>, AppError> {
    if !(2..=20).contains(&r.parts.len()) {
        return Err(AppError::Validation("split_parts"));
    }
    let mut amounts = Vec::with_capacity(r.parts.len());
    for p in &r.parts {
        amounts.push(money::parse_amount(&p.amount)?);
        check_description(&p.description)?;
    }
    let mut tx = as_user(&st.pool, u.id).await?;
    let (t, kind) = split_target(&mut tx, id).await?;
    if amounts.iter().sum::<Decimal>() != t.amount.abs() {
        return Err(AppError::Validation("split_sum"));
    }
    sqlx::query!("DELETE FROM entry WHERE split_parent_id = $1", id)
        .execute(&mut *tx)
        .await?;
    // A split entry is in the account's currency: the original the form set no longer describes it (an imported one in another currency stays).
    sqlx::query!(
        "UPDATE entry SET original_amount = NULL, original_currency = NULL
         WHERE id = $1 AND original_currency IN ('CRC', 'USD', 'EUR')",
        id
    )
    .execute(&mut *tx)
    .await?;
    let mut ids = vec![id];
    for (p, amount) in r.parts.iter().zip(amounts) {
        let (cat, foreign) = match p.category_id {
            Some(c) => {
                let (c, f) = map_category(&mut tx, t.account_id, c, kind.as_str()).await?;
                (Some(c), f)
            }
            None => (None, None),
        };
        let part = sqlx::query_scalar!(
            "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, time_known,
                                description, category_id, foreign_category, fx_override,
                                split_parent_id, created_by)
             SELECT p.account_id, p.kind, $2, p.currency, p.occurred_at, p.time_known, $3, $4, $5,
                    p.fx_override, p.id, $6
             FROM entry p WHERE p.id = $1
             RETURNING id",
            id,
            money::signed(kind, amount),
            p.description,
            cat,
            foreign,
            u.id
        )
        .fetch_one(&mut *tx)
        .await?;
        match &p.tag_ids {
            Some(mine) => {
                let tags = map_tags(&mut tx, t.account_id, mine).await?;
                add_tags(&mut tx, part, &tags).await?;
            }
            None => {
                sqlx::query!(
                    "INSERT INTO entry_tag (entry_id, tag_id) SELECT $2, tag_id FROM entry_tag WHERE entry_id = $1",
                    id,
                    part
                )
                .execute(&mut *tx)
                .await?;
            }
        }
        ids.push(part);
    }
    let (parent, parts): (Vec<_>, Vec<_>) = view(&mut tx, ids, &u.timezone)
        .await?
        .into_iter()
        .partition(|e| e.id == id);
    let entry = parent.into_iter().next().ok_or(AppError::NotFound)?;
    tx.commit().await?;
    Ok(Json(SplitOut { entry, parts }))
}

/// `DELETE /api/entries/{id}/split`: drops the parts; the parent is a plain entry again.
#[utoipa::path(delete, path = "/entries/{id}/split", params(("id" = Uuid, Path)), responses((status = 200, body = EntryOut)))]
pub async fn delete_split(
    State(st): State<AppState>,
    WriteUser(u): WriteUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<EntryOut>, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    split_target(&mut tx, id).await?;
    sqlx::query!("DELETE FROM entry WHERE split_parent_id = $1", id)
        .execute(&mut *tx)
        .await?;
    let out = view_one(&mut tx, id, &u.timezone).await?;
    tx.commit().await?;
    Ok(Json(out))
}

#[cfg(test)]
mod tests {
    use crate::testutil::{self, Auth};
    use axum::http::{Method, StatusCode};
    use serde_json::{Value, json};
    use sqlx::PgPool;
    use time::OffsetDateTime;
    use uuid::Uuid;

    const MONTH: &str = "from=2026-10-01T06:00:00Z&to=2026-11-01T06:00:00Z";

    fn expense(acc: Uuid, key: &str) -> Value {
        json!({"account_id": acc, "kind": "expense", "amount": "1500",
               "occurred_at": "2026-10-20T15:00:00Z", "idempotency_key": key})
    }

    async fn post(app: &axum::Router, a: &Auth, body: Value) -> (StatusCode, Value) {
        testutil::call_as(app.clone(), Method::POST, "/api/entries", a, Some(body)).await
    }

    async fn list(app: &axum::Router, a: &Auth, q: &str) -> Vec<Value> {
        let (s, b) = testutil::call_as(
            app.clone(),
            Method::GET,
            &format!("/api/entries?{q}"),
            a,
            None,
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        b.as_array().unwrap().clone()
    }

    async fn cookie(app: &axum::Router, email: &str) -> Auth {
        Auth::Cookie(testutil::login(app.clone(), email, testutil::PW).await)
    }

    fn find<'a>(v: &'a [Value], id: &str) -> &'a Value {
        v.iter().find(|e| e["id"] == id).unwrap()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn editing_an_occurrence_confirms_it(pool: PgPool) {
        let st = testutil::state(pool.clone());
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        let (s, r) = testutil::call_as(
            app.clone(),
            Method::POST,
            "/api/rules",
            &o,
            Some(
                json!({"account_id": fx.acc, "kind": "expense", "amount": "500",
                        "freq": "monthly", "variable": true, "anchor": "2026-10-20"}),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED, "{r}");
        let (s, e) = post(&app, &o, expense(fx.acc, "occ")).await;
        assert_eq!(s, StatusCode::CREATED, "{e}");
        let id: Uuid = e["id"].as_str().unwrap().parse().unwrap();
        sqlx::query!(
            "UPDATE entry SET rule_id = $2, occurrence_date = '2026-10-20', review_state = 'unreviewed' WHERE id = $1",
            id,
            r["id"].as_str().unwrap().parse::<Uuid>().unwrap()
        )
        .execute(&pool)
        .await
        .unwrap();
        let (s, e) = testutil::call_as(
            app.clone(),
            Method::PATCH,
            &format!("/api/entries/{id}"),
            &o,
            Some(json!({"amount": "612"})),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{e}");
        assert_eq!(e["review_state"], "none");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn create_list_update_delete_entry(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        let mut b = expense(fx.acc, "k1");
        b["category_id"] = json!(fx.own_cat);
        b["tag_ids"] = json!([fx.tag]);
        b["description"] = json!("pan");
        b["fx_override"] = json!("512");
        b["location"] = json!({"latitude": 9.934739, "longitude": -84.087502, "accuracy_m": 12.5});
        let (s, e) = post(&app, &o, b).await;
        assert_eq!(s, StatusCode::CREATED, "{e}");
        let id = e["id"].as_str().unwrap().to_string();
        let v = list(&app, &o, MONTH).await;
        let got = find(&v, &id);
        assert_eq!(got, &e, "list and create show the same entry");
        assert_eq!(
            (
                got["amount"].as_str(),
                got["currency"].as_str(),
                got["kind"].as_str(),
                got["when"].as_str(),
                got["occurred_at"].as_str()
            ),
            (
                Some("-1500.0000"),
                Some("CRC"),
                Some("expense"),
                Some("20/10/26 09:00"),
                Some("2026-10-20T15:00:00Z")
            )
        );
        assert_eq!(got["category"]["id"], json!(fx.own_cat));
        assert_eq!(got["fx_override"].as_str(), Some("512"));
        assert_eq!(got["tags"], json!([{"id": fx.tag, "name": "super"}]));
        assert_eq!(
            got["location"],
            json!({"latitude": 9.934739, "longitude": -84.087502, "accuracy_m": 12.5})
        );
        assert_eq!(
            (got["created_by_me"].as_bool(), got["shared"].as_bool()),
            (Some(true), Some(false))
        );
        let (s, e) = testutil::call_as(
            app.clone(),
            Method::PATCH,
            &format!("/api/entries/{id}"),
            &o,
            Some(
                json!({"description": "pan y leche", "amount": "200.25", "location": null,
                        "tag_ids": [], "review_state": "unreviewed"}),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{e}");
        assert_eq!(
            (
                e["amount"].as_str(),
                e["description"].as_str(),
                e["review_state"].as_str()
            ),
            (Some("-200.2500"), Some("pan y leche"), Some("unreviewed"))
        );
        assert!(e["location"].is_null() && e["tags"] == json!([]));
        let (s, _) = testutil::call_as(
            app.clone(),
            Method::DELETE,
            &format!("/api/entries/{id}"),
            &o,
            None,
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert!(
            list(&app, &o, MONTH)
                .await
                .iter()
                .all(|e| e["id"] != id.as_str())
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn create_entry_rejects_bad_amounts(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        for bad in [
            "",
            "0",
            "0.0000",
            "-5",
            "+5",
            " 5",
            "5 ",
            "1e3",
            "1.000,50",
            "1,5",
            "12.34567",
            "1000000000000000",
            "NaN",
            "inf",
            ".5",
            "5.",
            "0x10",
            "١٢",
        ] {
            let mut b = expense(fx.acc, "k");
            b["amount"] = json!(bad);
            let (s, e) = post(&app, &o, b).await;
            assert_eq!(
                (s, e["code"].as_str()),
                (StatusCode::BAD_REQUEST, Some("invalid_amount")),
                "{bad}"
            );
        }
        let mut b = expense(fx.acc, "k");
        b["amount"] = json!(1500);
        let (s, e) = post(&app, &o, b).await;
        assert_eq!(
            (s, e["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("bad_request"))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn same_idempotency_key_returns_same_entry(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st.clone(), "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        let (s1, a) = post(&app, &o, expense(fx.acc, "retry-1")).await;
        let (s2, b) = post(&app, &o, expense(fx.acc, "retry-1")).await;
        assert_eq!((s1, s2), (StatusCode::CREATED, StatusCode::OK));
        assert_eq!(a, b);
        // Two POSTs racing with one key: one row, both answers carry its id.
        let (r1, r2) = tokio::join!(
            post(&app, &o, expense(fx.acc, "race")),
            post(&app, &o, expense(fx.acc, "race"))
        );
        let mut codes = [r1.0, r2.0];
        codes.sort();
        assert_eq!(codes, [StatusCode::OK, StatusCode::CREATED]);
        assert_eq!(r1.1["id"], r2.1["id"]);
        // The key is per account: another account gets its own entry.
        let (_, _, acc2) = testutil::call(
            app.clone(),
            Method::POST,
            "/api/accounts",
            match &o {
                Auth::Cookie(c) => Some(c.as_str()),
                _ => None,
            },
            Some(json!({"name": "Otra", "currency": "CRC"})),
        )
        .await;
        let acc2: Uuid = acc2["id"].as_str().unwrap().parse().unwrap();
        let (s, c) = post(&app, &o, expense(acc2, "retry-1")).await;
        assert_eq!(s, StatusCode::CREATED);
        assert_ne!(c["id"], a["id"]);
        let v = list(&app, &o, MONTH).await;
        let n = |key_entry: &Value| v.iter().filter(|e| e["id"] == key_entry["id"]).count();
        assert_eq!((n(&a), n(&r1.1), v.len()), (1, 1, 4), "fixture + 3");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn when_is_formatted_in_callers_timezone(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        sqlx::query!(
            "UPDATE app_user SET timezone = 'Europe/Madrid' WHERE id = $1",
            fx.viewer
        )
        .execute(&st.pool)
        .await
        .unwrap();
        let app = crate::app(st, "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        let vw = cookie(&app, "viewer@x.io").await;
        let mut b = expense(fx.acc, "late");
        b["occurred_at"] = json!("2026-11-01T05:30:00Z");
        let (_, e) = post(&app, &o, b).await;
        assert_eq!(e["when"].as_str(), Some("31/10/26 23:30"));
        let id = e["id"].as_str().unwrap();
        let v = list(
            &app,
            &vw,
            "from=2026-11-01T00:00:00Z&to=2026-11-02T00:00:00Z",
        )
        .await;
        assert_eq!(find(&v, id)["when"].as_str(), Some("01/11/26 06:30"));
        // CR month bounds, as RFC 3339 and as local dates in the caller's timezone.
        assert!(list(&app, &o, MONTH).await.iter().any(|e| e["id"] == id));
        let local = "from=2026-10-01&to=2026-11-01";
        assert!(list(&app, &o, local).await.iter().any(|e| e["id"] == id));
        assert!(
            list(&app, &vw, local).await.iter().all(|e| e["id"] != id),
            "in Madrid it is already November"
        );
        let mut b = expense(fx.acc, "dateonly");
        b["occurred_at"] = json!("2026-11-01T05:30:00Z");
        b["time_known"] = json!(false);
        let (_, e) = post(&app, &o, b).await;
        assert_eq!(
            (e["when"].as_str(), e["time_known"].as_bool()),
            (Some("31/10/26"), Some(false))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn local_time_input_uses_callers_timezone(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        sqlx::query!(
            "UPDATE app_user SET timezone = 'Europe/Madrid' WHERE id = $1",
            fx.stranger
        )
        .execute(&st.pool)
        .await
        .unwrap();
        let app = crate::app(st, "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        let mut b = expense(fx.acc, "local");
        b["occurred_at"] = json!("2026-10-31T23:30");
        let (s, e) = post(&app, &o, b).await;
        assert_eq!(s, StatusCode::CREATED, "{e}");
        assert_eq!(
            (
                e["occurred_at"].as_str(),
                e["when"].as_str(),
                e["occurred_local"].as_str()
            ),
            (
                Some("2026-11-01T05:30:00Z"),
                Some("31/10/26 23:30"),
                Some("2026-10-31T23:30")
            )
        );
        let id = e["id"].as_str().unwrap().to_string();
        let m = cookie(&app, "stranger@x.io").await;
        let (s, acc) = testutil::call_as(
            app.clone(),
            Method::POST,
            "/api/accounts",
            &m,
            Some(json!({"name": "Madrid", "currency": "CRC"})),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED, "{acc}");
        let madrid: Uuid = acc["id"].as_str().unwrap().parse().unwrap();
        let mut b = expense(madrid, "local");
        b["occurred_at"] = json!("2026-10-31T23:30");
        let (_, e) = post(&app, &m, b).await;
        assert_eq!(e["occurred_at"].as_str(), Some("2026-10-31T22:30:00Z"));
        // DST: a skipped local time is refused, a repeated one takes the earlier instant.
        let mut b = expense(madrid, "gap");
        b["occurred_at"] = json!("2026-03-29T02:30");
        let (s, e) = post(&app, &m, b).await;
        assert_eq!(
            (s, e["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("invalid_date"))
        );
        let mut b = expense(madrid, "overlap");
        b["occurred_at"] = json!("2026-10-25T02:30");
        let (s, e) = post(&app, &m, b).await;
        assert_eq!(
            (s, e["occurred_at"].as_str()),
            (StatusCode::CREATED, Some("2026-10-25T00:30:00Z"))
        );
        for bad in [
            "2026-10-31 23:30",
            "31/10/26",
            "2026-10-31T23:30:00",
            "2026-10-31T24:00",
        ] {
            let mut b = expense(fx.acc, "bad");
            b["occurred_at"] = json!(bad);
            let (s, e) = post(&app, &o, b).await;
            assert_eq!(
                (s, e["code"].as_str()),
                (StatusCode::BAD_REQUEST, Some("invalid_date")),
                "{bad}"
            );
        }
        assert!(
            list(&app, &o, "month=2026-10")
                .await
                .iter()
                .any(|e| e["id"] == id.as_str())
        );
        assert!(
            list(&app, &o, "month=2026-11")
                .await
                .iter()
                .all(|e| e["id"] != id.as_str())
        );
        for (q, code) in [
            ("month=2026-13", "invalid_date"),
            ("month=2026-1", "invalid_date"),
            ("month=2026-10&from=2026-10-01", "bad_request"),
        ] {
            let (s, e) = testutil::call_as(
                app.clone(),
                Method::GET,
                &format!("/api/entries?{q}"),
                &o,
                None,
            )
            .await;
            assert_eq!(
                (s, e["code"].as_str()),
                (StatusCode::BAD_REQUEST, Some(code)),
                "{q}"
            );
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn fx_override_field_renamed(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        let mut b = expense(fx.acc, "old");
        b["rate_to_main"] = json!("500");
        let (s, e) = post(&app, &o, b).await;
        assert_eq!(
            (s, e["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("bad_request"))
        );
        let mut b = expense(fx.acc, "new");
        b["fx_override"] = json!("500");
        let (s, e) = post(&app, &o, b).await;
        assert_eq!(s, StatusCode::CREATED, "{e}");
        assert_eq!(e["fx_override"].as_str(), Some("500"));
        assert!(e.get("rate_to_main").is_none());
    }

    // 0010's pw_convert failed (55000) on a session's first override call: list on a new pool.
    #[sqlx::test(migrations = "../../migrations")]
    async fn override_converts_on_a_fresh_connection(pool: PgPool) {
        let st = testutil::state(pool.clone());
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        let (_, acc) = testutil::call_as(
            app.clone(),
            Method::POST,
            "/api/accounts",
            &o,
            Some(json!({"name": "Dolares", "currency": "USD"})),
        )
        .await;
        let mut b = expense(acc["id"].as_str().unwrap().parse().unwrap(), "usd");
        b["amount"] = json!("10");
        b["fx_override"] = json!("500");
        let (_, usd) = post(&app, &o, b).await;
        let mut b = expense(fx.acc, "crc");
        b["amount"] = json!("1000");
        b["fx_override"] = json!("500");
        let (_, crc) = post(&app, &o, b).await;
        let fresh = || crate::app(testutil::state(pool.clone()), "/nonexistent");
        let main = |v: &[Value], e: &Value| {
            find(v, e["id"].as_str().unwrap())["amount_main"]
                .as_str()
                .map(str::to_string)
        };
        let v = list(&fresh(), &o, MONTH).await;
        assert_eq!(main(&v, &usd).as_deref(), Some("-5000.0000"), "CRC viewer");
        let (s, _) = testutil::call_as(
            app,
            Method::PATCH,
            "/api/me",
            &o,
            Some(json!({"main_currency": "USD"})),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let v = list(&fresh(), &o, MONTH).await;
        assert_eq!(main(&v, &crc).as_deref(), Some("-2.0000"), "USD viewer");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn amount_main_is_in_callers_currency(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        sqlx::query!(
            "INSERT INTO fx_rate (day, base, quote, buy, sell, source)
             VALUES ('2026-10-10', 'USD', 'CRC', 506, 513.5, 'manual')"
        )
        .execute(&st.pool)
        .await
        .unwrap();
        let app = crate::app(st, "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        let (s, acc) = testutil::call_as(
            app.clone(),
            Method::POST,
            "/api/accounts",
            &o,
            Some(json!({"name": "Dolares", "currency": "USD"})),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED, "{acc}");
        let usd: Uuid = acc["id"].as_str().unwrap().parse().unwrap();
        let mut b = expense(usd, "usd");
        b["amount"] = json!("10");
        b["occurred_at"] = json!("2026-10-18T15:00:00Z");
        let (_, e) = post(&app, &o, b).await;
        let usd_id = e["id"].as_str().unwrap().to_string();
        assert_eq!(
            (e["amount_main"].as_str(), e["main_currency"].as_str()),
            (Some("-5135.0000"), Some("CRC"))
        );
        let mut b = expense(usd, "early");
        b["occurred_at"] = json!("2026-10-01T15:00:00Z");
        let (_, e) = post(&app, &o, b).await;
        assert!(e["amount_main"].is_null(), "no rate yet: {e}");
        let v = list(&app, &o, "month=2026-10").await;
        assert_eq!(
            find(&v, &fx.entry.to_string())["amount_main"].as_str(),
            Some("-1000.0000")
        );
        let me =
            |body: Value| testutil::call_as(app.clone(), Method::PATCH, "/api/me", &o, Some(body));
        let (s, e) = me(json!({"main_currency": "GBP"})).await;
        assert_eq!(
            (s, e["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("invalid_currency"))
        );
        let (s, e) = me(json!({"main_currency": "USD"})).await;
        assert_eq!(
            (s, e["main_currency"].as_str()),
            (StatusCode::OK, Some("USD")),
            "{e}"
        );
        let (_, e) = testutil::call_as(app.clone(), Method::GET, "/api/me", &o, None).await;
        assert_eq!(e["main_currency"].as_str(), Some("USD"));
        let v = list(&app, &o, "month=2026-10").await;
        assert_eq!(
            (
                find(&v, &fx.entry.to_string())["amount_main"].as_str(),
                find(&v, &usd_id)["amount_main"].as_str(),
                find(&v, &usd_id)["main_currency"].as_str()
            ),
            (Some("-1.9763"), Some("-10.0000"), Some("USD"))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn editor_category_maps_to_owner_by_name(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let mut tx = crate::db::as_user(&st.pool, fx.editor).await.unwrap();
        let comida = sqlx::query_scalar!(
            "INSERT INTO category (owner_id, name, kind) VALUES ($1, 'comida', 'expense') RETURNING id",
            fx.editor
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        let gym = sqlx::query_scalar!(
            "INSERT INTO category (owner_id, name, kind) VALUES ($1, 'Gym', 'expense') RETURNING id",
            fx.editor
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        let super_tag = sqlx::query_scalar!(
            "INSERT INTO tag (owner_id, name) VALUES ($1, 'SUPER') RETURNING id",
            fx.editor
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        let solo = sqlx::query_scalar!(
            "INSERT INTO tag (owner_id, name) VALUES ($1, 'solo-mio') RETURNING id",
            fx.editor
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let app = crate::app(st.clone(), "/nonexistent");
        let (o, ed, vw) = (
            cookie(&app, "owner@x.io").await,
            cookie(&app, "editor@x.io").await,
            cookie(&app, "viewer@x.io").await,
        );
        // Matched by name: stored under the owner's "Comida", the editor gets theirs back.
        let mut b = expense(fx.acc, "e1");
        b["category_id"] = json!(comida);
        b["tag_ids"] = json!([super_tag, solo]);
        let (s, e) = post(&app, &ed, b).await;
        assert_eq!(s, StatusCode::CREATED, "{e}");
        assert_eq!(
            (&e["category"]["id"], &e["category"]["name"]),
            (&json!(comida), &json!("comida"))
        );
        assert_eq!(e["tags"], json!([{"id": super_tag, "name": "SUPER"}]));
        let id1 = e["id"].as_str().unwrap().to_string();
        let v = list(&app, &o, MONTH).await;
        let c = &find(&v, &id1)["category"];
        assert_eq!(
            (&c["id"], &c["name"]),
            (&json!(fx.own_cat), &json!("Comida"))
        );
        assert_eq!(
            find(&v, &id1)["tags"],
            json!([{"id": fx.tag, "name": "super"}])
        );
        // No match: the owner's Shared labelled "Gym · editor"; the editor still sees "Gym".
        let mut b = expense(fx.acc, "e2");
        b["category_id"] = json!(gym);
        let (_, e) = post(&app, &ed, b).await;
        assert_eq!(
            e["category"],
            json!({"id": gym, "name": "Gym", "system": false, "original": null, "owner": null})
        );
        let id2 = e["id"].as_str().unwrap().to_string();
        let v = list(&app, &ed, MONTH).await;
        assert_eq!(find(&v, &id2)["category"]["id"], json!(gym));
        let v = list(&app, &o, MONTH).await;
        let c = &find(&v, &id2)["category"];
        assert_eq!(
            (&c["system"], &c["original"], &c["owner"]),
            (&json!(true), &json!("Gym"), &json!("editor"))
        );
        let v = list(&app, &vw, MONTH).await;
        let c = &find(&v, &id2)["category"];
        assert_eq!(
            (&c["system"], &c["original"], &c["owner"]),
            (&json!(true), &json!("Gym"), &json!("editor"))
        );
        // PATCH maps the same way, and back to a match.
        let (s, e) = testutil::call_as(
            app.clone(),
            Method::PATCH,
            &format!("/api/entries/{id2}"),
            &ed,
            Some(json!({"category_id": comida})),
        )
        .await;
        assert_eq!((s, &e["category"]["id"]), (StatusCode::OK, &json!(comida)));
        let v = list(&app, &o, MONTH).await;
        assert_eq!(find(&v, &id2)["category"]["id"], json!(fx.own_cat));
        // Editing tags replaces only the tags the editor can see: owner-only tags stay.
        let mut tx = crate::db::as_user(&st.pool, fx.owner).await.unwrap();
        let private = sqlx::query_scalar!(
            "INSERT INTO tag (owner_id, name) VALUES ($1, 'privado') RETURNING id",
            fx.owner
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        let fid: Uuid = id1.parse().unwrap();
        sqlx::query!(
            "INSERT INTO entry_tag (entry_id, tag_id) VALUES ($1, $2)",
            fid,
            private
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let (s, e) = testutil::call_as(
            app.clone(),
            Method::PATCH,
            &format!("/api/entries/{id1}"),
            &ed,
            Some(json!({"tag_ids": []})),
        )
        .await;
        assert_eq!((s, &e["tags"]), (StatusCode::OK, &json!([])));
        let v = list(&app, &o, MONTH).await;
        assert_eq!(
            find(&v, &id1)["tags"],
            json!([{"id": private, "name": "privado"}])
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn entry_authz(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st.clone(), "/nonexistent");
        let who = testutil::principals(app.clone()).await;
        let q = format!("/api/entries?{MONTH}&account={}", fx.acc);
        for (name, a) in &who {
            let (s, b) = testutil::call_as(app.clone(), Method::GET, &q, a, None).await;
            let want = match *name {
                "stranger" => StatusCode::NOT_FOUND,
                "anon" => StatusCode::UNAUTHORIZED,
                "bearer_write" => StatusCode::FORBIDDEN,
                _ => StatusCode::OK,
            };
            assert_eq!(s, want, "GET {name}");
            if s == StatusCode::OK {
                assert_eq!(b.as_array().map(Vec::len), Some(1), "{name}");
            }
        }
        // Without an account filter the stranger simply sees nothing.
        let (_, a) = &who[3];
        let (s, b) = testutil::call_as(
            app.clone(),
            Method::GET,
            &format!("/api/entries?{MONTH}"),
            a,
            None,
        )
        .await;
        assert_eq!((s, b), (StatusCode::OK, json!([])));
        for (name, a) in &who {
            let (s, _) = post(&app, a, expense(fx.acc, name)).await;
            assert_eq!(
                s,
                testutil::write_status(name, StatusCode::CREATED),
                "POST {name}"
            );
        }
        for (name, a) in &who {
            let e = new_expense(&st, fx.owner, fx.acc).await;
            let uri = format!("/api/entries/{e}");
            let (s, _) = testutil::call_as(
                app.clone(),
                Method::PATCH,
                &uri,
                a,
                Some(json!({"description": "x"})),
            )
            .await;
            assert_eq!(
                s,
                testutil::write_status(name, StatusCode::OK),
                "PATCH {name}"
            );
            let (s, _) = testutil::call_as(app.clone(), Method::DELETE, &uri, a, None).await;
            // a token that only writes entries cannot delete: that needs the `delete` scope
            let want = if *name == "bearer_write" {
                StatusCode::FORBIDDEN
            } else {
                testutil::write_status(name, StatusCode::OK)
            };
            assert_eq!(s, want, "DELETE {name}");
        }
        // The editor can't pass the owner's category (only their own).
        let ed = cookie(&app, "editor@x.io").await;
        let mut b = expense(fx.acc, "own-cat");
        b["category_id"] = json!(fx.own_cat);
        let (s, e) = post(&app, &ed, b).await;
        assert_eq!(
            (s, e["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("invalid_category"))
        );
        let mut b = expense(fx.acc, "own-tag");
        b["tag_ids"] = json!([fx.tag]);
        let (s, e) = post(&app, &ed, b).await;
        assert_eq!(
            (s, e["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("invalid_tag"))
        );
        // Cookie without Origin is refused before anything else.
        let (s, _, e) = {
            use axum::body::Body;
            use http_body_util::BodyExt;
            use tower::ServiceExt;
            let Auth::Cookie(c) = &ed else { unreachable!() };
            let r = axum::http::Request::post("/api/entries")
                .header("host", "localhost")
                .header("cookie", c)
                .header("content-type", "application/json")
                .body(Body::from(expense(fx.acc, "no-origin").to_string()))
                .unwrap();
            let res = app.clone().oneshot(r).await.unwrap();
            let s = res.status();
            let b = res.into_body().collect().await.unwrap().to_bytes();
            (s, (), serde_json::from_slice::<Value>(&b).unwrap())
        };
        assert_eq!(
            (s, e["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("bad_origin"))
        );
        let (s, _) = testutil::call_as(
            app.clone(),
            Method::PATCH,
            "/api/entries/not-a-uuid",
            &ed,
            Some(json!({})),
        )
        .await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
    }

    pub(crate) async fn new_expense(st: &crate::AppState, user: Uuid, acc: Uuid) -> Uuid {
        let mut tx = crate::db::as_user(&st.pool, user).await.unwrap();
        let id = sqlx::query_scalar!(
            "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, created_by)
             VALUES ($1, 'expense', -1000, 'CRC', '2026-10-10T12:00:00Z', $2) RETURNING id",
            acc,
            user
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        id
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn entry_input_validation(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        let secret = "SECRET-INPUT-ECHO";
        let cases: Vec<(&str, Value, &str)> = vec![
            (
                "occurred_at",
                json!(format!("{secret} 2026")),
                "invalid_date",
            ),
            ("occurred_at", json!("2026-10-20 15:00"), "invalid_date"),
            ("description", json!("x".repeat(501)), "invalid_description"),
            ("description", json!("a\u{0}b"), "invalid_description"),
            (
                "idempotency_key",
                json!("k\u{0}"),
                "invalid_idempotency_key",
            ),
            (
                "idempotency_key",
                json!("k".repeat(101)),
                "invalid_idempotency_key",
            ),
            ("idempotency_key", json!(""), "invalid_idempotency_key"),
            (
                "location",
                json!({"latitude": 91, "longitude": 0}),
                "invalid_location",
            ),
            (
                "location",
                json!({"latitude": 9, "longitude": 181}),
                "invalid_location",
            ),
            ("location", json!({"latitude": 9}), "location_pair"),
            (
                "location",
                json!({"accuracy_m": 5}),
                "accuracy_needs_location",
            ),
            (
                "location",
                json!({"latitude": 9, "longitude": 9, "accuracy_m": -1}),
                "invalid_location",
            ),
            ("fx_override", json!("0"), "invalid_rate"),
            ("category_id", json!(Uuid::new_v4()), "invalid_category"),
            ("tag_ids", json!([Uuid::new_v4()]), "invalid_tag"),
            ("kind", json!("transfer"), "bad_request"),
            ("surprise", json!(1), "bad_request"),
        ];
        for (field, val, code) in cases {
            let mut b = expense(fx.acc, "v");
            b[field] = val;
            let (s, e) = post(&app, &o, b).await;
            assert_eq!(
                (s, e["code"].as_str()),
                (StatusCode::BAD_REQUEST, Some(code)),
                "{field}"
            );
            assert!(!e.to_string().contains(secret));
        }
        // NUL can't be stored in text: refused at the boundary, not a 500.
        for (uri, body) in [
            (
                "/api/categories",
                json!({"name": "a\u{0}", "kind": "expense"}),
            ),
            ("/api/tags", json!({"name": "a\u{0}"})),
            (
                "/api/accounts",
                json!({"name": "a\u{0}", "currency": "CRC"}),
            ),
        ] {
            let (s, e) = testutil::call_as(app.clone(), Method::POST, uri, &o, Some(body)).await;
            assert_eq!(
                (s, e["code"].as_str()),
                (StatusCode::BAD_REQUEST, Some("invalid_name")),
                "{uri}"
            );
        }
        // An income category on an expense is refused.
        let mut b = expense(fx.acc, "v");
        b["kind"] = json!("income");
        b["category_id"] = json!(fx.own_cat);
        let (_, e) = post(&app, &o, b).await;
        assert_eq!(e["code"].as_str(), Some("invalid_category"));
        let get = |q: &'static str| {
            let app = app.clone();
            let o = o.clone();
            async move {
                let (s, b) =
                    testutil::call_as(app, Method::GET, &format!("/api/entries?{q}"), &o, None)
                        .await;
                (s, b["code"].as_str().map(str::to_string))
            }
        };
        let bad = StatusCode::BAD_REQUEST;
        for (q, code) in [
            (
                "from=2026-01-01T00:00:00Z&to=2027-02-06T00:00:00Z",
                "range_too_large",
            ),
            ("from=2026-01-01T00:00:00Z", "range_required"),
            ("", "range_required"),
            ("from=2026-02-01&to=2026-01-01", "invalid_range"),
            ("from=yesterday&to=2026-01-01", "invalid_date"),
            ("from=2026-01-01&to=2026-02-01&account=nope", "bad_request"),
        ] {
            assert_eq!(get(q).await, (bad, Some(code.to_string())), "{q}");
        }
        assert_eq!(
            get("from=2026-01-01T00:00:00Z&to=2027-02-05T00:00:00Z")
                .await
                .0,
            StatusCode::OK,
            "400 days is fine"
        );
        let id = fx.entry;
        for (body, code) in [
            (json!({"amount": null}), "bad_request"),
            (json!({"amount": "1e3"}), "invalid_amount"),
            (json!({"review_state": "maybe"}), "invalid_review_state"),
            (json!({"kind": "income"}), "bad_request"),
        ] {
            let (s, e) = testutil::call_as(
                app.clone(),
                Method::PATCH,
                &format!("/api/entries/{id}"),
                &o,
                Some(body.clone()),
            )
            .await;
            assert_eq!((s, e["code"].as_str()), (bad, Some(code)), "{body}");
        }
    }

    async fn split(app: &axum::Router, a: &Auth, id: Uuid, parts: Value) -> (StatusCode, Value) {
        testutil::call_as(
            app.clone(),
            Method::PUT,
            &format!("/api/entries/{id}/split"),
            a,
            Some(json!({ "parts": parts })),
        )
        .await
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn split_and_unsplit(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let mut tx = crate::db::as_user(&st.pool, fx.owner).await.unwrap();
        let bebidas = sqlx::query_scalar!(
            "INSERT INTO category (owner_id, name, kind) VALUES ($1, 'Bebidas', 'expense') RETURNING id",
            fx.owner
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        let rate: rust_decimal::Decimal = "512".parse().unwrap();
        sqlx::query!(
            "UPDATE entry SET fx_override = $2 WHERE id = $1",
            fx.entry,
            rate
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let app = crate::app(st.clone(), "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        let balance = || {
            let (app, o) = (app.clone(), o.clone());
            async move {
                let (_, b) = testutil::call_as(app, Method::GET, "/api/accounts", &o, None).await;
                b[0]["balance"].as_str().unwrap().to_string()
            }
        };
        let (s, b) = split(
            &app,
            &o,
            fx.entry,
            json!([{"amount": "600", "category_id": fx.own_cat},
                   {"amount": "400", "category_id": bebidas, "description": "jugo"}]),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        assert_eq!(
            (b["id"].as_str(), b["is_split_parent"].as_bool()),
            (Some(fx.entry.to_string().as_str()), Some(true))
        );
        let parts = b["parts"].as_array().unwrap();
        let mut got: Vec<_> = parts
            .iter()
            .map(|p| {
                (
                    p["amount"].as_str().unwrap(),
                    p["category"]["name"].as_str().unwrap(),
                    p["split_parent_id"].as_str().unwrap(),
                    p["when"].as_str().unwrap(),
                )
            })
            .collect();
        got.sort();
        let parent = fx.entry.to_string();
        assert_eq!(
            got,
            [
                ("-400.0000", "Bebidas", parent.as_str(), "15/10/26 12:00"),
                ("-600.0000", "Comida", parent.as_str(), "15/10/26 12:00")
            ]
        );
        // Parts carry the parent's rate and, without tag_ids of their own, its tags.
        for p in parts {
            assert_eq!(p["fx_override"].as_str(), Some("512"));
            assert_eq!(p["tags"], json!([{"id": fx.tag, "name": "super"}]));
        }
        assert_eq!(balance().await, "-1000.0000");
        let v = list(&app, &o, MONTH).await;
        assert_eq!(v.len(), 3, "parent and parts are listed");
        // Replacing keeps exactly the new parts; explicit tag_ids replace the parent's tags.
        let (s, b) = split(
            &app,
            &o,
            fx.entry,
            json!([{"amount": "100", "tag_ids": []}, {"amount": "200"}, {"amount": "700"}]),
        )
        .await;
        assert_eq!(
            (s, b["parts"].as_array().map(Vec::len)),
            (StatusCode::OK, Some(3))
        );
        let untagged: Vec<_> = b["parts"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| p["tags"] == json!([]))
            .map(|p| p["amount"].as_str().unwrap())
            .collect();
        assert_eq!(untagged, ["-100.0000"]);
        assert_eq!(list(&app, &o, MONTH).await.len(), 4);
        for (parts, code) in [
            (json!([{"amount": "600"}, {"amount": "300"}]), "split_sum"),
            (json!([{"amount": "1000"}]), "split_parts"),
            (json!([]), "split_parts"),
            (json!(vec![json!({"amount": "50"}); 21]), "split_parts"),
            (
                json!([{"amount": "0"}, {"amount": "1000"}]),
                "invalid_amount",
            ),
            (
                json!([{"amount": "500", "category_id": Uuid::new_v4()}, {"amount": "500"}]),
                "invalid_category",
            ),
            (
                json!([{"amount": "500", "kind": "income"}, {"amount": "500"}]),
                "bad_request",
            ),
        ] {
            let (s, e) = split(&app, &o, fx.entry, parts.clone()).await;
            assert_eq!(
                (s, e["code"].as_str()),
                (StatusCode::BAD_REQUEST, Some(code)),
                "{parts}"
            );
        }
        // The parent's amount is the parts' sum: change it through the split.
        let (s, e) = testutil::call_as(
            app.clone(),
            Method::PATCH,
            &format!("/api/entries/{}", fx.entry),
            &o,
            Some(json!({"amount": "5"})),
        )
        .await;
        assert_eq!(
            (s, e["code"].as_str()),
            (StatusCode::CONFLICT, Some("split_parent"))
        );
        // Moving the parent's date moves its parts.
        let (s, _) = testutil::call_as(
            app.clone(),
            Method::PATCH,
            &format!("/api/entries/{}", fx.entry),
            &o,
            Some(json!({"occurred_at": "2026-10-16T18:00:00Z", "time_known": false})),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let v = list(&app, &o, MONTH).await;
        assert!(v.iter().all(|e| e["when"] == "16/10/26"), "{v:?}");
        let (s, b) = testutil::call_as(
            app.clone(),
            Method::DELETE,
            &format!("/api/entries/{}/split", fx.entry),
            &o,
            None,
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(
            (b["is_split_parent"].as_bool(), b["amount"].as_str()),
            (Some(false), Some("-1000.0000"))
        );
        assert_eq!(list(&app, &o, MONTH).await.len(), 1);
        assert_eq!(balance().await, "-1000.0000");
        // Only expenses and incomes split.
        let mut tx = crate::db::as_user(&st.pool, fx.owner).await.unwrap();
        let tr = sqlx::query_scalar!(
            "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, created_by)
             VALUES ($1, 'transfer', -10, 'CRC', '2026-10-16T12:00:00Z', $2) RETURNING id",
            fx.acc,
            fx.owner
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let (s, e) = split(&app, &o, tr, json!([{"amount": "5"}, {"amount": "5"}])).await;
        assert_eq!(
            (s, e["code"].as_str()),
            (StatusCode::CONFLICT, Some("not_splittable"))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn split_part_cannot_be_deleted_alone(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        let (_, b) = split(
            &app,
            &o,
            fx.entry,
            json!([{"amount": "600"}, {"amount": "400"}]),
        )
        .await;
        let part = b["parts"][0]["id"].as_str().unwrap().to_string();
        for (m, uri, body) in [
            (Method::DELETE, format!("/api/entries/{part}"), None),
            (
                Method::PATCH,
                format!("/api/entries/{part}"),
                Some(json!({"amount": "1"})),
            ),
            (
                Method::PUT,
                format!("/api/entries/{part}/split"),
                Some(json!({"parts": [{"amount": "300"}, {"amount": "300"}]})),
            ),
            (Method::DELETE, format!("/api/entries/{part}/split"), None),
        ] {
            let (s, e) = testutil::call_as(app.clone(), m.clone(), &uri, &o, body).await;
            assert_eq!(
                (s, e["code"].as_str()),
                (StatusCode::CONFLICT, Some("split_part")),
                "{m} {uri}"
            );
        }
        let v = list(&app, &o, MONTH).await;
        assert!(v.iter().any(|e| e["id"] == part.as_str()));
        // Deleting the parent takes its parts along.
        let (s, _) = testutil::call_as(
            app.clone(),
            Method::DELETE,
            &format!("/api/entries/{}", fx.entry),
            &o,
            None,
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert!(list(&app, &o, MONTH).await.is_empty());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn split_authz_and_editor_categories(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st.clone(), "/nonexistent");
        let who = testutil::principals(app.clone()).await;
        for (name, a) in &who {
            let e = new_expense(&st, fx.owner, fx.acc).await;
            let (s, _) = split(&app, a, e, json!([{"amount": "1"}, {"amount": "999"}])).await;
            assert_eq!(
                s,
                testutil::write_status(name, StatusCode::OK),
                "PUT {name}"
            );
            let (s, _) = testutil::call_as(
                app.clone(),
                Method::DELETE,
                &format!("/api/entries/{e}/split"),
                a,
                None,
            )
            .await;
            // a token that only writes entries cannot delete: that needs the `delete` scope
            let want = if *name == "bearer_write" {
                StatusCode::FORBIDDEN
            } else {
                testutil::write_status(name, StatusCode::OK)
            };
            assert_eq!(s, want, "DELETE {name}");
            if *name == "bearer_write" {
                // the refused unsplit left the parts: undo them as the owner so the later checks start clean
                let owner = &who.iter().find(|(n, _)| *n == "owner").unwrap().1;
                let uri = format!("/api/entries/{e}/split");
                let (s, _) =
                    testutil::call_as(app.clone(), Method::DELETE, &uri, owner, None).await;
                assert_eq!(s, StatusCode::OK);
            }
        }
        // The editor splits with their own categories and gets them back.
        let mut tx = crate::db::as_user(&st.pool, fx.editor).await.unwrap();
        let comida = sqlx::query_scalar!(
            "INSERT INTO category (owner_id, name, kind) VALUES ($1, 'COMIDA', 'expense') RETURNING id",
            fx.editor
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        let gym = sqlx::query_scalar!(
            "INSERT INTO category (owner_id, name, kind) VALUES ($1, 'Gym', 'expense') RETURNING id",
            fx.editor
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let ed = cookie(&app, "editor@x.io").await;
        let (s, b) = split(
            &app,
            &ed,
            fx.entry,
            json!([{"amount": "600", "category_id": comida}, {"amount": "400", "category_id": gym}]),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        let mut ids: Vec<_> = b["parts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["category"]["id"].as_str().unwrap().to_string())
            .collect();
        ids.sort();
        let mut want = vec![comida.to_string(), gym.to_string()];
        want.sort();
        assert_eq!(ids, want);
        let o = cookie(&app, "owner@x.io").await;
        let v = list(&app, &o, MONTH).await;
        let mut owner_view: Vec<_> = v
            .iter()
            .filter(|e| !e["split_parent_id"].is_null())
            .map(|e| {
                (
                    e["category"]["name"].as_str().unwrap().to_string(),
                    e["category"]["original"].as_str().map(str::to_string),
                )
            })
            .collect();
        owner_view.sort();
        assert_eq!(
            owner_view,
            [
                ("Comida".to_string(), None),
                ("Shared".to_string(), Some("Gym".to_string()))
            ]
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn split_waits_for_a_concurrent_parent_write(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st.clone(), "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        // Another writer holds the parent and changes its amount while the split runs.
        let mut tx = crate::db::as_user(&st.pool, fx.owner).await.unwrap();
        sqlx::query!(
            "SELECT 1 AS one FROM entry WHERE id = $1 FOR UPDATE",
            fx.entry
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        let put = tokio::spawn({
            let (app, o) = (app.clone(), o.clone());
            async move {
                split(
                    &app,
                    &o,
                    fx.entry,
                    json!([{"amount": "600"}, {"amount": "400"}]),
                )
                .await
            }
        });
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert!(!put.is_finished(), "the split waits for the parent's lock");
        sqlx::query!("UPDATE entry SET amount = -900 WHERE id = $1", fx.entry)
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let (s, e) = put.await.unwrap();
        assert_eq!(
            (s, e["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("split_sum")),
            "checked against the amount committed meanwhile"
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn asking_for_a_switched_off_account_by_id_lists_it(pool: PgPool) {
        let st = testutil::state(pool.clone());
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        sqlx::query("UPDATE app_user SET hidden_accounts = ARRAY[$2]::uuid[] WHERE id = $1")
            .bind(fx.owner)
            .bind(fx.acc)
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(list(&app, &o, "month=2026-10").await.len(), 0);
        let by_id = format!("month=2026-10&account={}", fx.acc);
        assert_eq!(list(&app, &o, &by_id).await.len(), 1);
        assert_eq!(
            list(&app, &o, &format!("{by_id}&exclude={}", fx.acc))
                .await
                .len(),
            0
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn list_exclude(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        assert_eq!(
            list(&app, &o, &format!("month=2026-10&exclude={}", fx.acc))
                .await
                .len(),
            0
        );
        let other = Uuid::new_v4();
        assert_eq!(
            list(&app, &o, &format!("month=2026-10&exclude={other}"))
                .await
                .len(),
            1
        );
        let (s, b) = testutil::call_as(
            app.clone(),
            Method::GET,
            "/api/entries?month=2026-10&exclude=nope",
            &o,
            None,
        )
        .await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("bad_request"))
        );
    }

    async fn new_account(
        st: &crate::AppState,
        user: Uuid,
        name: &str,
        cur: &str,
        share: Option<(Uuid, &str)>,
    ) -> Uuid {
        let mut tx = crate::db::as_user(&st.pool, user).await.unwrap();
        let id = sqlx::query_scalar!(
            "INSERT INTO account (owner_id, name, currency) VALUES ($1, $2, $3) RETURNING id",
            user,
            name,
            cur
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        if let Some((u, perm)) = share {
            sqlx::query!(
                "INSERT INTO account_share (account_id, user_id, permission) VALUES ($1, $2, $3)",
                id,
                u,
                perm
            )
            .execute(&mut *tx)
            .await
            .unwrap();
        }
        tx.commit().await.unwrap();
        id
    }

    async fn patch(app: &axum::Router, a: &Auth, id: Uuid, body: Value) -> (StatusCode, Value) {
        testutil::call_as(
            app.clone(),
            Method::PATCH,
            &format!("/api/entries/{id}"),
            a,
            Some(body),
        )
        .await
    }

    async fn balance(app: &axum::Router, a: &Auth, acc: Uuid) -> String {
        let (_, b) = testutil::call_as(app.clone(), Method::GET, "/api/accounts", a, None).await;
        let id = acc.to_string();
        let r = b
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["id"] == id.as_str());
        r.unwrap()["balance"].as_str().unwrap().to_string()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn move_entry_to_another_account(pool: PgPool) {
        let st = testutil::state(pool.clone());
        let fx = testutil::shared_fixture(&st).await;
        let ahorros = new_account(&st, fx.owner, "Ahorros", "CRC", None).await;
        let app = crate::app(st, "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        assert_eq!(balance(&app, &o, fx.acc).await, "-1000.0000");
        let (s, e) = patch(&app, &o, fx.entry, json!({"account_id": ahorros})).await;
        assert_eq!(s, StatusCode::OK, "{e}");
        assert_eq!(e["account_id"], json!(ahorros));
        // Category and tags stay (same owner).
        assert_eq!(e["category"]["id"], json!(fx.own_cat));
        assert_eq!(e["tags"][0]["id"], json!(fx.tag));
        assert_eq!(balance(&app, &o, fx.acc).await, "0.0000");
        assert_eq!(balance(&app, &o, ahorros).await, "-1000.0000");
        // Moving to the account it is already in is a no-op.
        let (s, _) = patch(&app, &o, fx.entry, json!({"account_id": ahorros})).await;
        assert_eq!(s, StatusCode::OK);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn move_entry_refusals(pool: PgPool) {
        let st = testutil::state(pool.clone());
        let fx = testutil::shared_fixture(&st).await;
        let ahorros = new_account(&st, fx.owner, "Ahorros", "CRC", None).await;
        let usd = new_account(&st, fx.owner, "Dolares", "USD", None).await;
        let theirs = new_account(&st, fx.stranger, "Ajena", "CRC", None).await;
        // The editor's own account, shared to the owner with edit (other owner) and view.
        let ed_edit = new_account(&st, fx.editor, "Ed edit", "CRC", Some((fx.owner, "edit"))).await;
        let ed_view = new_account(&st, fx.editor, "Ed view", "CRC", Some((fx.owner, "view"))).await;
        let app = crate::app(st.clone(), "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        let ed = cookie(&app, "editor@x.io").await;
        let vw = cookie(&app, "viewer@x.io").await;
        let code = |r: (StatusCode, Value)| (r.0, r.1["code"].as_str().map(str::to_string));
        let want = |s, c: &str| (s, Some(c.to_string()));
        let move_to = |a: Uuid| json!({"account_id": a});

        let r = patch(&app, &o, fx.entry, move_to(usd)).await;
        assert_eq!(code(r), want(StatusCode::BAD_REQUEST, "currency_mismatch"));
        let r = patch(&app, &o, fx.entry, move_to(ed_edit)).await;
        assert_eq!(code(r), want(StatusCode::BAD_REQUEST, "different_owner"));
        let r = patch(&app, &o, fx.entry, move_to(ed_view)).await;
        assert_eq!(r.0, StatusCode::FORBIDDEN);
        let r = patch(&app, &o, fx.entry, move_to(theirs)).await;
        assert_eq!(r.0, StatusCode::NOT_FOUND);
        // A view-only member cannot move; an editor can.
        let r = patch(&app, &vw, fx.entry, move_to(ahorros)).await;
        assert_eq!(r.0, StatusCode::FORBIDDEN);
        let (s, _) = patch(&app, &ed, fx.entry, move_to(fx.acc)).await;
        assert_eq!(s, StatusCode::OK);
        // The editor cannot move into an account that is not shared with them.
        let r = patch(&app, &ed, fx.entry, move_to(ahorros)).await;
        assert_eq!(r.0, StatusCode::NOT_FOUND);

        // Not movable: transfer legs, split parent and part, installment entries.
        let (s, t) = testutil::call_as(
            app.clone(),
            Method::POST,
            "/api/transfers",
            &o,
            Some(
                json!({"from_account": fx.acc, "to_account": ahorros, "amount": "5",
                        "occurred_at": "2026-10-20T15:00:00Z", "idempotency_key": "tr"}),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED, "{t}");
        let leg: Uuid = t["out"]["id"].as_str().unwrap().parse().unwrap();
        let r = patch(&app, &o, leg, move_to(ahorros)).await;
        assert_eq!(code(r), want(StatusCode::BAD_REQUEST, "not_movable"));

        let (s, sp) = split(
            &app,
            &o,
            fx.entry,
            json!([{"amount": "600"}, {"amount": "400"}]),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{sp}");
        let r = patch(&app, &o, fx.entry, move_to(ahorros)).await;
        assert_eq!(code(r), want(StatusCode::BAD_REQUEST, "not_movable"));
        let part: Uuid = sp["parts"][0]["id"].as_str().unwrap().parse().unwrap();
        let r = patch(&app, &o, part, move_to(ahorros)).await;
        assert_eq!(code(r), want(StatusCode::BAD_REQUEST, "not_movable"));

        let mut b = expense(fx.acc, "inst");
        b["installments"] = json!(3);
        let (s, e) = post(&app, &o, b).await;
        assert_eq!(s, StatusCode::CREATED, "{e}");
        let id: Uuid = e["id"].as_str().unwrap().parse().unwrap();
        let r = patch(&app, &o, id, move_to(ahorros)).await;
        assert_eq!(code(r), want(StatusCode::BAD_REQUEST, "not_movable"));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn move_entry_drops_rule_link_and_keeps_bank_import(pool: PgPool) {
        let st = testutil::state(pool.clone());
        let fx = testutil::shared_fixture(&st).await;
        let ahorros = new_account(&st, fx.owner, "Ahorros", "CRC", None).await;
        let app = crate::app(st.clone(), "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        let (s, r) = testutil::call_as(
            app.clone(),
            Method::POST,
            "/api/rules",
            &o,
            Some(
                json!({"account_id": fx.acc, "kind": "expense", "amount": "500",
                        "freq": "monthly", "anchor": "2026-10-20"}),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED, "{r}");
        let rule: Uuid = r["id"].as_str().unwrap().parse().unwrap();
        // A bank-imported (fingerprinted) occurrence of the rule, whose date the job already passed.
        sqlx::query!(
            "UPDATE entry SET rule_id = $2, occurrence_date = '2026-10-20', import_sig = 'x' WHERE id = $1",
            fx.entry,
            rule
        )
        .execute(&pool)
        .await
        .unwrap();
        let now = OffsetDateTime::now_utc();
        let today = crate::state::local_date(now, "America/Costa_Rica");
        sqlx::query!(
            "UPDATE recurrence_rule SET done_through = $2 WHERE id = $1",
            rule,
            today
        )
        .execute(&pool)
        .await
        .unwrap();
        let (s, e) = patch(&app, &o, fx.entry, json!({"account_id": ahorros})).await;
        assert_eq!(s, StatusCode::OK, "{e}");
        // The job has passed that date, so it does not make the occurrence again in the old account.
        let count = || sqlx::query_scalar!("SELECT count(*) AS \"n!\" FROM entry");
        let before = count().fetch_one(&pool).await.unwrap();
        let u = crate::notify::triggers::TickUser {
            id: fx.owner,
            timezone: "America/Costa_Rica".into(),
            language: "en".into(),
            monthly_report: false,
            month_start_day: 1,
        };
        crate::notify::triggers::recurring(&st, &u, now)
            .await
            .unwrap();
        assert_eq!(count().fetch_one(&pool).await.unwrap(), before);
        let row = sqlx::query!(
            "SELECT account_id, rule_id, occurrence_date FROM entry WHERE id = $1",
            fx.entry
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(
            (row.account_id, row.rule_id, row.occurrence_date),
            (ahorros, None, None)
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn move_entry_idempotency_collision_is_a_conflict(pool: PgPool) {
        let st = testutil::state(pool.clone());
        let fx = testutil::shared_fixture(&st).await;
        let ahorros = new_account(&st, fx.owner, "Ahorros", "CRC", None).await;
        let app = crate::app(st, "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        let (_, a) = post(&app, &o, expense(fx.acc, "same")).await;
        let (s, b) = post(&app, &o, expense(ahorros, "same")).await;
        assert_eq!(s, StatusCode::CREATED, "{b}");
        let id: Uuid = a["id"].as_str().unwrap().parse().unwrap();
        let (s, e) = patch(&app, &o, id, json!({"account_id": ahorros})).await;
        assert_eq!(
            (s, e["code"].as_str()),
            (StatusCode::CONFLICT, Some("conflict"))
        );
        // Nothing moved.
        assert_eq!(balance(&app, &o, ahorros).await, "-1500.0000");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn owed_occurrence_is_not_movable_and_never_duplicates(pool: PgPool) {
        let st = testutil::state(pool.clone());
        let fx = testutil::shared_fixture(&st).await;
        let ahorros = new_account(&st, fx.owner, "Ahorros", "CRC", None).await;
        let app = crate::app(st.clone(), "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        let now = OffsetDateTime::now_utc();
        let today = crate::state::local_date(now, "America/Costa_Rica");
        let (s, r) = testutil::call_as(
            app.clone(),
            Method::POST,
            "/api/rules",
            &o,
            Some(
                json!({"account_id": fx.acc, "kind": "expense", "amount": "500",
                        "freq": "monthly", "anchor": today.to_string()}),
            ),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED, "{r}");
        let rule: Uuid = r["id"].as_str().unwrap().parse().unwrap();
        // Today's occurrence is fulfilled by an existing entry; the job has not passed today yet.
        sqlx::query!(
            "UPDATE entry SET rule_id = $2, occurrence_date = $3 WHERE id = $1",
            fx.entry,
            rule,
            today
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query!(
            "UPDATE recurrence_rule SET done_through = $2 WHERE id = $1",
            rule,
            today - time::Duration::days(1)
        )
        .execute(&pool)
        .await
        .unwrap();
        let (s, e) = patch(&app, &o, fx.entry, json!({"account_id": ahorros})).await;
        assert_eq!(
            (s, e["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("rule_occurrence"))
        );
        let count = || sqlx::query_scalar!("SELECT count(*) AS \"n!\" FROM entry");
        let before = count().fetch_one(&pool).await.unwrap();
        let u = crate::notify::triggers::TickUser {
            id: fx.owner,
            timezone: "America/Costa_Rica".into(),
            language: "en".into(),
            monthly_report: false,
            month_start_day: 1,
        };
        crate::notify::triggers::recurring(&st, &u, now)
            .await
            .unwrap();
        assert_eq!(count().fetch_one(&pool).await.unwrap(), before);
        let row = sqlx::query!(
            "SELECT account_id, rule_id FROM entry WHERE id = $1",
            fx.entry
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!((row.account_id, row.rule_id), (fx.acc, Some(rule)));
    }
    #[sqlx::test(migrations = "../../migrations")]
    async fn original_currency_create_edit_and_refusals(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        let st_ = cookie(&app, "stranger@x.io").await;
        let code = |r: (StatusCode, Value)| (r.0, r.1["code"].as_str().map(str::to_string));
        let bad = |c: &str| (StatusCode::BAD_REQUEST, Some(c.to_string()));
        let with = |key: &str, amount: Value, cur: Value| {
            let mut b = expense(fx.acc, key);
            b["amount"] = json!("19.50");
            b["original_amount"] = amount;
            b["original_currency"] = cur;
            b
        };

        // The account amount is what is stored; the typed amount and currency ride along as the original.
        let (s, e) = post(&app, &o, with("fx1", json!("10000"), json!("USD"))).await;
        assert_eq!(s, StatusCode::CREATED, "{e}");
        assert_eq!(
            (
                e["amount"].as_str(),
                e["currency"].as_str(),
                e["original_amount"].as_str(),
                e["original_currency"].as_str()
            ),
            (
                Some("-19.5000"),
                Some("CRC"),
                Some("10000.0000"),
                Some("USD")
            )
        );
        let id: Uuid = e["id"].as_str().unwrap().parse().unwrap();

        // Refusals: half a pair, unknown currency, not positive, the account's own currency, not a decimal.
        for (k, a, c, want) in [
            ("a", json!("5"), json!(null), "original_incomplete"),
            ("b", json!(null), json!("USD"), "original_incomplete"),
            ("c", json!("5"), json!("GBP"), "invalid_currency"),
            ("d", json!("0"), json!("USD"), "invalid_amount"),
            ("e", json!("-5"), json!("USD"), "invalid_amount"),
            ("f", json!("5"), json!("CRC"), "original_same_currency"),
            ("g", json!("0.5e1"), json!("USD"), "invalid_amount"),
        ] {
            assert_eq!(code(post(&app, &o, with(k, a, c)).await), bad(want), "{k}");
        }

        // Editing: correct the account amount, the typed original stays.
        let (s, e) = patch(&app, &o, id, json!({"amount": "19.90"})).await;
        assert_eq!(s, StatusCode::OK, "{e}");
        assert_eq!(
            (
                e["amount"].as_str(),
                e["original_amount"].as_str(),
                e["original_currency"].as_str()
            ),
            (Some("-19.9000"), Some("10000.0000"), Some("USD"))
        );
        // Change the original; absent fields elsewhere stay.
        let (s, e) = patch(
            &app,
            &o,
            id,
            json!({"original_amount": "12000", "original_currency": "EUR"}),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{e}");
        assert_eq!(
            (
                e["amount"].as_str(),
                e["original_amount"].as_str(),
                e["original_currency"].as_str()
            ),
            (Some("-19.9000"), Some("12000.0000"), Some("EUR"))
        );
        for (a, c, want) in [
            (json!("5"), json!(null), "original_incomplete"),
            (json!(null), json!("USD"), "original_incomplete"),
            (json!("5"), json!("GBP"), "invalid_currency"),
            (json!("0"), json!("USD"), "invalid_amount"),
            (json!("5"), json!("CRC"), "original_same_currency"),
        ] {
            let r = patch(
                &app,
                &o,
                id,
                json!({"original_amount": a, "original_currency": c}),
            )
            .await;
            assert_eq!(code(r), bad(want));
        }
        let (_, e) = patch(&app, &o, id, json!({})).await;
        assert_eq!(
            e["original_amount"],
            json!("12000.0000"),
            "refusals changed nothing"
        );

        // Another user cannot see it, let alone change it; a viewer is refused.
        let r = patch(
            &app,
            &st_,
            id,
            json!({"original_amount": "1", "original_currency": "USD"}),
        )
        .await;
        assert_eq!(r.0, StatusCode::NOT_FOUND);
        let vw = cookie(&app, "viewer@x.io").await;
        let r = patch(
            &app,
            &vw,
            id,
            json!({"original_amount": "1", "original_currency": "USD"}),
        )
        .await;
        assert_eq!(r.0, StatusCode::FORBIDDEN);

        // Both null clears it.
        let (s, e) = patch(
            &app,
            &o,
            id,
            json!({"original_amount": null, "original_currency": null}),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{e}");
        assert_eq!(
            (&e["original_amount"], &e["original_currency"]),
            (&json!(null), &json!(null))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn original_currency_is_blocked_for_cuotas_splits_and_rules(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        let code = |r: (StatusCode, Value)| (r.0, r.1["code"].as_str().map(str::to_string));
        let blocked = (
            StatusCode::BAD_REQUEST,
            Some("original_not_supported".to_string()),
        );
        let pair = json!({"original_amount": "5", "original_currency": "USD"});

        // Create.
        let mut b = expense(fx.acc, "inst");
        b["installments"] = json!(3);
        b["original_amount"] = json!("5");
        b["original_currency"] = json!("USD");
        assert_eq!(code(post(&app, &o, b).await), blocked);
        let mut b = expense(fx.acc, "rep");
        b["repeat"] = json!({"freq": "monthly"});
        b["original_amount"] = json!("5");
        b["original_currency"] = json!("USD");
        assert_eq!(code(post(&app, &o, b).await), blocked);

        // Edit: a cuota, a recurring occurrence, a split parent.
        let mut b = expense(fx.acc, "inst2");
        b["installments"] = json!(3);
        let (_, cuota) = post(&app, &o, b).await;
        let mut b = expense(fx.acc, "rep2");
        b["repeat"] = json!({"freq": "monthly"});
        let (_, rule) = post(&app, &o, b).await;
        for e in [&cuota, &rule] {
            let id: Uuid = e["id"].as_str().unwrap().parse().unwrap();
            assert_eq!(code(patch(&app, &o, id, pair.clone()).await), blocked);
        }
        let (s, _) = testutil::call_as(
            app.clone(),
            Method::PUT,
            &format!("/api/entries/{}/split", fx.entry),
            &o,
            Some(json!({"parts": [{"amount": "600"}, {"amount": "400"}]})),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(code(patch(&app, &o, fx.entry, pair).await), blocked);
    }
    #[sqlx::test(migrations = "../../migrations")]
    async fn splitting_or_making_cuotas_drops_the_original(pool: PgPool) {
        let st = testutil::state(pool.clone());
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        let o = cookie(&app, "owner@x.io").await;
        let make = |key: &str| {
            let mut b = expense(fx.acc, key);
            b["amount"] = json!("20");
            b["original_amount"] = json!("10000");
            b["original_currency"] = json!("USD");
            b
        };
        // An imported charge in a currency the form cannot set.
        let gbp = || async {
            sqlx::query_scalar!(
                "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, created_by, original_amount, original_currency)
                 VALUES ($1, 'expense', -20, 'CRC', '2026-10-20T15:00:00Z', $2, 15, 'GBP') RETURNING id",
                fx.acc,
                fx.owner
            )
            .fetch_one(&pool)
            .await
            .unwrap()
        };
        let (_, a) = post(&app, &o, make("s1")).await;
        let (_, c) = post(&app, &o, make("s2")).await;
        let (a, c): (Uuid, Uuid) = (
            a["id"].as_str().unwrap().parse().unwrap(),
            c["id"].as_str().unwrap().parse().unwrap(),
        );
        let (ga, gc) = (gbp().await, gbp().await);
        for id in [a, ga] {
            let (s, e) = split(&app, &o, id, json!([{"amount": "12"}, {"amount": "8"}])).await;
            assert_eq!(s, StatusCode::OK, "{e}");
        }
        for (id, key) in [(c, "cuotas"), (gc, "cuotas-gbp")] {
            let (s, e) = testutil::call_as(
                app.clone(),
                Method::POST,
                &format!("/api/entries/{id}/installments"),
                &o,
                Some(json!({"installments": 2, "idempotency_key": key})),
            )
            .await;
            assert_eq!(s, StatusCode::CREATED, "{e}");
        }
        let all = list(&app, &o, MONTH).await;
        for id in [a, c] {
            let e = find(&all, &id.to_string());
            assert_eq!(
                (&e["original_amount"], &e["original_currency"]),
                (&json!(null), &json!(null))
            );
        }
        for id in [ga, gc] {
            let e = find(&all, &id.to_string());
            assert_eq!(
                (
                    e["original_amount"].as_str(),
                    e["original_currency"].as_str()
                ),
                (Some("15.0000"), Some("GBP"))
            );
        }
        // The split parent keeps its amount and sign; a cuota stays an expense.
        assert_eq!(find(&all, &a.to_string())["amount"], json!("-20.0000"));
        assert!(
            find(&all, &c.to_string())["amount"]
                .as_str()
                .unwrap()
                .starts_with('-')
        );
    }
}
