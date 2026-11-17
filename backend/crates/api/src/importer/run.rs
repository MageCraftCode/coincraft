//! The import runner: stages write catalog rows as the user (RLS) and map source ids to local
//! ids in `source_ref`, so a rerun updates instead of duplicating.
use super::{ImportError, Source};
use crate::{AppState, db::as_user, error::AppError};
use chrono::{Datelike, NaiveDate, TimeZone, Utc};
use import_ext::{
    plan::{Kind, MarkerTags, Planned, marker_tags, plan_entry},
    source::{Account, Category, Entry, Me, Tag, display_name, exact},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgConnection;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

mod budgets;

/// A run silent for this long is dead (crashed server), not slow.
const STALE_MINUTES: i32 = 10;

#[derive(Deserialize, Serialize, utoipa::ToSchema, Clone, Debug)]
pub struct Merge {
    pub from: String,
    pub into: String,
}

#[derive(Debug)]
pub struct Fail {
    pub paused: bool,
    pub code: &'static str,
}

impl From<ImportError> for Fail {
    fn from(e: ImportError) -> Self {
        Self {
            paused: e == ImportError::Unauthorized,
            code: e.code(),
        }
    }
}
impl From<AppError> for Fail {
    fn from(_: AppError) -> Self {
        ImportError::Internal.into()
    }
}
impl From<sqlx::Error> for Fail {
    fn from(_: sqlx::Error) -> Self {
        ImportError::Internal.into()
    }
}

fn fresh_counts() -> Value {
    let z = json!({"created": 0, "updated": 0, "unchanged": 0, "skipped": 0});
    let e = json!({"created": 0, "updated": 0, "unchanged": 0, "skipped_deleted": 0, "skipped_split": 0, "truncated": 0});
    json!({"accounts": z, "categories": z, "tags": z, "entries": e, "budgets": z, "rules": z})
}

fn bump(counts: &mut Value, kind: &str, what: &str) {
    let n = &mut counts[kind][what];
    *n = (n.as_i64().unwrap_or(0) + 1).into();
}

fn cut(s: String, max: usize) -> String {
    s.chars()
        .take(max)
        .collect::<String>()
        .trim_end()
        .to_owned()
}

/// Starts a run in the background.
pub async fn start(st: &AppState, user: Uuid, merges: Vec<Merge>) -> Result<Uuid, AppError> {
    let id = begin(st, user).await?;
    let st = st.clone();
    tokio::spawn(async move {
        // A panic in the worker must not leave the run `running` until the stale bound.
        if tokio::spawn(run(st.clone(), user, id, merges))
            .await
            .is_err()
        {
            finish(&st, user, id, "failed", Some("internal")).await;
        }
    });
    Ok(id)
}

/// Refusals are decided here, before anything runs; on success the run row exists.
pub async fn begin(st: &AppState, user: Uuid) -> Result<Uuid, AppError> {
    Source::for_user(st, user).await?;
    let token_set = sqlx::query_scalar!(
        "SELECT updated_at FROM secret WHERE owner_id = $1 AND kind = 'import_token'",
        user
    )
    .fetch_optional(&st.pool)
    .await?;
    let mut tx = as_user(&st.pool, user).await?;
    // A crashed run would otherwise hold the one-running slot forever.
    sqlx::query!(
        "UPDATE import_run SET status = 'failed', error = 'interrupted', finished_at = now()
         WHERE owner_id = pw_uid() AND status = 'running'
           AND updated_at < now() - make_interval(mins => $1)",
        STALE_MINUTES
    )
    .execute(&mut *tx)
    .await?;
    let last = sqlx::query!(
        "SELECT status, finished_at FROM import_run WHERE owner_id = pw_uid()
         ORDER BY started_at DESC LIMIT 1"
    )
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(l) = last
        && l.status == "paused"
        && let (Some(set), Some(fin)) = (token_set, l.finished_at)
        && set <= fin
    {
        return Err(AppError::Conflict("import_token_rejected"));
    }
    let id = sqlx::query_scalar!(
        "INSERT INTO import_run (owner_id) VALUES ($1) RETURNING id",
        user
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(
        |e| match e.as_database_error().and_then(|d| d.code()).as_deref() {
            Some("23505") => AppError::Conflict("import_running"),
            _ => e.into(),
        },
    )?;
    tx.commit().await?;
    Ok(id)
}

pub async fn run(st: AppState, user: Uuid, run_id: Uuid, merges: Vec<Merge>) {
    let (status, error) = match stages(&st, user, run_id, &merges).await {
        Ok(()) => ("done", None),
        Err(f) if f.paused => ("paused", Some(f.code)),
        Err(f) => ("failed", Some(f.code)),
    };
    finish(&st, user, run_id, status, error).await;
    if status == "paused" {
        crate::notify::triggers::job_paused(&st, user, "import", format!("paused:import:{run_id}"))
            .await;
    }
}

/// Only a still-running run can be finished: one flipped to `failed` by `begin` keeps that.
async fn finish(st: &AppState, user: Uuid, run_id: Uuid, status: &str, error: Option<&str>) {
    let r = async {
        let mut tx = as_user(&st.pool, user).await?;
        sqlx::query!(
            "UPDATE import_run SET status = $2, error = $3, updated_at = now(), finished_at = now()
             WHERE id = $1 AND owner_id = pw_uid() AND status = 'running'",
            run_id,
            status,
            error
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok::<_, AppError>(())
    }
    .await;
    // Ids and codes only: never upstream text.
    tracing::info!(%run_id, status, error, finish_written = r.is_ok(), "import run ended");
}

/// Keeps the run fresh (stale = no heartbeat for `STALE_MINUTES`). Call it per fetched page and
/// per write batch, inside the batch's transaction: if the run was flipped to `failed` meanwhile
/// it errors, the batch rolls back and the worker stops.
pub async fn heartbeat(conn: &mut PgConnection, run_id: Uuid) -> Result<(), Fail> {
    let n = sqlx::query!(
        "UPDATE import_run SET updated_at = now()
         WHERE id = $1 AND owner_id = pw_uid() AND status = 'running'",
        run_id
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    if n == 0 {
        return Err(Fail {
            paused: false,
            code: "interrupted",
        });
    }
    Ok(())
}

async fn progress(
    st: &AppState,
    user: Uuid,
    run_id: Uuid,
    stage: &str,
    counts: &Value,
) -> Result<(), Fail> {
    let mut tx = as_user(&st.pool, user).await?;
    save(&mut tx, run_id, stage, counts).await?;
    tx.commit().await?;
    Ok(())
}

async fn save(
    conn: &mut PgConnection,
    run_id: Uuid,
    stage: &str,
    counts: &Value,
) -> Result<(), Fail> {
    let n = sqlx::query!(
        "UPDATE import_run SET stage = $2, counts = $3, updated_at = now()
         WHERE id = $1 AND owner_id = pw_uid() AND status = 'running'",
        run_id,
        stage,
        counts
    )
    .execute(&mut *conn)
    .await?
    .rows_affected();
    if n == 0 {
        return Err(Fail {
            paused: false,
            code: "interrupted",
        });
    }
    Ok(())
}

async fn stages(st: &AppState, user: Uuid, run_id: Uuid, merges: &[Merge]) -> Result<(), Fail> {
    let src = Source::for_user(st, user).await?;
    let accounts: Vec<Account> = src.get_all("/accounts").await?;
    let categories: Vec<Category> = src.get_all("/categories").await?;
    let tags: Vec<Tag> = src.get_all("/tags").await?;
    check_merges(&categories, merges).map_err(|code| Fail {
        paused: false,
        code,
    })?;
    let mut counts = fresh_counts();

    let mut tx = as_user(&st.pool, user).await?;
    heartbeat(&mut tx, run_id).await?;
    for a in &accounts {
        account(&mut tx, user, a, &mut counts).await?;
    }
    tx.commit().await?;
    progress(st, user, run_id, "categories", &counts).await?;

    let mut tx = as_user(&st.pool, user).await?;
    heartbeat(&mut tx, run_id).await?;
    catalog_categories(&mut tx, user, &categories, merges, &mut counts).await?;
    tx.commit().await?;
    progress(st, user, run_id, "tags", &counts).await?;

    let mut tx = as_user(&st.pool, user).await?;
    heartbeat(&mut tx, run_id).await?;
    catalog_tags(&mut tx, user, &tags, &mut counts).await?;
    tx.commit().await?;
    progress(st, user, run_id, "entries", &counts).await?;

    let seen = entries(
        st,
        user,
        run_id,
        &src,
        &accounts,
        &categories,
        &tags,
        &mut counts,
    )
    .await?;
    progress(st, user, run_id, "budgets", &counts).await?;
    let (skipped_items, budgets_unavailable) =
        budgets::stage(st, user, run_id, &src, &accounts, &seen, &mut counts).await?;
    progress(st, user, run_id, "report", &counts).await?;
    let mut rep = super::report::build(
        st,
        user,
        run_id,
        &src,
        &accounts,
        &categories,
        &seen,
        &mut counts,
    )
    .await?;
    rep["skipped_items"] = Value::Array(skipped_items);
    rep["budgets_unavailable"] = budgets_unavailable.into();
    let mut tx = as_user(&st.pool, user).await?;
    heartbeat(&mut tx, run_id).await?;
    let n = sqlx::query!(
        "UPDATE import_run SET report = $2, counts = $3, stage = 'done', updated_at = now()
         WHERE id = $1 AND owner_id = pw_uid() AND status = 'running'",
        run_id,
        rep,
        counts
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if n == 0 {
        return Err(Fail {
            paused: false,
            code: "interrupted",
        });
    }
    tx.commit().await?;
    Ok(())
}

/// Source-id to local-row maps, read once after the catalog stages. Only rows that still exist
/// and belong to the user are in them: a missing key means "deleted locally".
pub(super) struct Maps {
    pub accounts: HashMap<String, Uuid>,
    /// source id -> (local id, kind, name)
    pub categories: HashMap<String, (Uuid, String, String)>,
    tags: HashMap<String, Uuid>,
}

pub(super) async fn load_maps(conn: &mut PgConnection) -> Result<Maps, sqlx::Error> {
    let accounts = sqlx::query!(
        "SELECT s.source_id, a.id FROM source_ref s JOIN account a ON a.id = s.local_id
         WHERE s.owner_id = pw_uid() AND s.kind = 'account' AND a.owner_id = pw_uid()"
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(|r| (r.source_id, r.id))
    .collect();
    let categories = sqlx::query!(
        "SELECT s.source_id, c.id, c.kind, c.name FROM source_ref s JOIN category c ON c.id = s.local_id
         WHERE s.owner_id = pw_uid() AND s.kind = 'category' AND c.owner_id = pw_uid()"
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(|r| (r.source_id, (r.id, r.kind, r.name)))
    .collect();
    let tags = sqlx::query!(
        "SELECT s.source_id, t.id FROM source_ref s JOIN tag t ON t.id = s.local_id
         WHERE s.owner_id = pw_uid() AND s.kind = 'tag' AND t.owner_id = pw_uid()"
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(|r| (r.source_id, r.id))
    .collect();
    Ok(Maps {
        accounts,
        categories,
        tags,
    })
}

/// What the entries stage saw at the source, for the report.
pub(super) struct Seen {
    pub main: String,
    pub tz: String,
    pub today: NaiveDate,
    /// Every fetched source entry id (planned or not) -> its source category.
    pub entry_cat: HashMap<String, Option<String>>,
    /// Fetched entries per source account.
    pub fetched: HashMap<String, i64>,
    /// Entries the planner legitimately skipped (templates, future...), per source account.
    pub skipped: HashMap<String, HashMap<&'static str, i64>>,
    pub first: Option<NaiveDate>,
    /// Recurring templates, for the rules step.
    pub templates: Vec<Entry>,
}

struct Ctx {
    user: Uuid,
    tz: String,
    maps: Maps,
    markers: MarkerTags,
    main: String,
    today: NaiveDate,
    /// source account id -> currency
    currency: HashMap<String, String>,
    /// source category id -> type, to tell `system` from unknown
    cat_type: HashMap<String, String>,
}

#[allow(clippy::too_many_arguments)]
async fn entries(
    st: &AppState,
    user: Uuid,
    run_id: Uuid,
    src: &Source,
    accounts: &[Account],
    categories: &[Category],
    tags: &[Tag],
    counts: &mut Value,
) -> Result<Seen, Fail> {
    let me: Me = src.get("/me").await?;
    let tz = sqlx::query_scalar!("SELECT timezone FROM app_user WHERE id = $1", user)
        .fetch_one(&st.pool)
        .await?;
    let today = Utc::now()
        .with_timezone(&tz.parse().unwrap_or(chrono_tz::America::Costa_Rica))
        .date_naive();
    let mut tx = as_user(&st.pool, user).await?;
    let maps = load_maps(&mut tx).await?;
    tx.commit().await?;
    let mut seen_all = Seen {
        main: me.currency.main.clone(),
        tz: tz.clone(),
        today,
        entry_cat: HashMap::new(),
        fetched: HashMap::new(),
        skipped: HashMap::new(),
        first: None,
        templates: Vec::new(),
    };
    let ctx = Ctx {
        user,
        tz,
        maps,
        markers: marker_tags(tags),
        main: me.currency.main,
        today,
        currency: accounts
            .iter()
            .map(|a| (a.id.clone(), a.currency.code.clone()))
            .collect(),
        cat_type: categories
            .iter()
            .map(|c| (c.id.clone(), c.r#type.clone()))
            .collect(),
    };
    let first = me
        .joined
        .as_deref()
        .and_then(|j| j.get(..4))
        .and_then(|y| y.parse::<i32>().ok())
        .unwrap_or(2000);
    for y in first..=today.year() {
        // The first window reaches back to 2000: entries dated before `joined` still count.
        let from = if y == first { first.min(2000) } else { y };
        let to = if y == today.year() {
            today.to_string()
        } else {
            format!("{y}-12-31")
        };
        let mut url = format!("/entries?from={from}-01-01&to={to}&per_page=200");
        let mut seen = HashSet::new();
        loop {
            // A source whose next link repeats (or never ends) must not spin forever.
            if seen.len() >= super::client::MAX_PAGES || !seen.insert(url.clone()) {
                return Err(ImportError::Unavailable.into());
            }
            let (rows, next): (Vec<Entry>, _) = src.page(&url).await?;
            // One transaction per fetched page: heartbeat first, counts saved with the writes.
            let mut tx = as_user(&st.pool, user).await?;
            heartbeat(&mut tx, run_id).await?;
            for e in &rows {
                seen_all.entry_cat.insert(e.id.clone(), e.category.clone());
                *seen_all.fetched.entry(e.account.clone()).or_default() += 1;
                entry(&mut tx, &ctx, e, counts, &mut seen_all).await?;
                if e.repeat.as_ref().and_then(|r| r.template) == Some(true) || e.id.ends_with('T') {
                    seen_all.templates.push(e.clone());
                }
            }
            save(&mut tx, run_id, "entries", counts).await?;
            tx.commit().await?;
            match next {
                Some(n) => url = n,
                None => break,
            }
        }
    }
    // One-sided transfer legs (counterpart missing, unmapped, or same sign) are reported, not hidden.
    let n = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM source_ref s JOIN entry e ON e.id = s.local_id
           WHERE s.owner_id = pw_uid() AND s.kind = 'entry' AND e.kind = 'transfer'
             AND e.transfer_pair_id IS NULL"#
    )
    .fetch_one(&mut *as_user(&st.pool, user).await?)
    .await?;
    counts["entries"]["unpaired"] = n.into();
    Ok(seen_all)
}

/// Local noon of a source date, as UTC. Moved here from `import_ext` so that crate carries no zones;
/// step 4 of the chrono removal rewrites it on `tz`.
fn local_noon(date: time::Date, tz: &str) -> chrono::DateTime<Utc> {
    let date = crate::chrono_bridge::date_out(date);
    let zone = tz
        .parse::<chrono_tz::Tz>()
        .unwrap_or(chrono_tz::America::Costa_Rica);
    let local = date.and_hms_opt(12, 0, 0);
    match local.and_then(|v| zone.from_local_datetime(&v).single()) {
        Some(v) => v.with_timezone(&Utc),
        None => Utc.from_utc_datetime(&date.and_hms_opt(12, 0, 0).unwrap_or_default()),
    }
}

async fn entry(
    tx: &mut PgConnection,
    ctx: &Ctx,
    e: &Entry,
    counts: &mut Value,
    seen: &mut Seen,
) -> Result<(), Fail> {
    let Some(cur) = ctx.currency.get(&e.account) else {
        bump(counts, "entries", "unknown_account");
        return Ok(());
    };
    if !crate::money::CURRENCIES.contains(&cur.as_str()) {
        bump(counts, "entries", "unsupported_currency");
        return Ok(());
    }
    let p = match plan_entry(
        e,
        cur,
        &ctx.main,
        crate::chrono_bridge::date_in(ctx.today),
        &ctx.markers,
    ) {
        Ok(p) => p,
        Err(skip) => {
            *seen
                .skipped
                .entry(e.account.clone())
                .or_default()
                .entry(skip.code())
                .or_default() += 1;
            bump(counts, "entries", skip.code());
            return Ok(());
        }
    };
    seen.first = Some(
        seen.first
            .map_or(crate::chrono_bridge::date_out(p.date), |f| {
                f.min(crate::chrono_bridge::date_out(p.date))
            }),
    );
    let Some(&account) = ctx.maps.accounts.get(&p.account) else {
        bump(counts, "entries", "skipped_deleted");
        return Ok(());
    };
    if p.truncated {
        bump(counts, "entries", "truncated");
    }
    let category = category_for(tx, ctx, &p, counts).await?;
    let mut tag_ids: Vec<Uuid> = Vec::new();
    for t in &p.tags {
        match ctx.maps.tags.get(t) {
            Some(id) if !tag_ids.contains(id) => tag_ids.push(*id),
            Some(_) => {}
            None => bump(counts, "entries", "unknown_tag"),
        }
    }
    tag_ids.sort();
    let at = local_noon(p.date, &ctx.tz);
    let (lat, lon) = p.location.unzip();
    let kind = p.kind.as_str();

    let (local, outcome) = if let Some(local) = mapped(tx, "entry", &p.source_id).await? {
        // The join on the owner's account keeps the importer off anyone else's rows.
        let cur_row = sqlx::query!(
            r#"SELECT (e.split_parent_id IS NOT NULL
                       OR EXISTS (SELECT 1 FROM entry c WHERE c.split_parent_id = e.id)) AS "split!",
                      e.transfer_pair_id, e.amount
               FROM entry e JOIN account a ON a.id = e.account_id AND a.owner_id = pw_uid()
               WHERE e.id = $1"#,
            local
        )
        .fetch_optional(&mut *tx)
        .await?;
        match cur_row {
            None => {
                bump(counts, "entries", "skipped_deleted");
                return Ok(());
            }
            Some(r) if r.split => {
                bump(counts, "entries", "skipped_split");
                return Ok(());
            }
            // The pair trigger rejects a leg that stops being a transfer or flips sign while
            // paired: unpair both ways first; `pair_legs` re-links if it is still valid.
            Some(r)
                if r.transfer_pair_id.is_some()
                    && (p.kind != Kind::Transfer
                        || r.amount.is_sign_negative() != p.amount.is_sign_negative()) =>
            {
                sqlx::query!(
                    "UPDATE entry SET transfer_pair_id = NULL WHERE id = $1 OR transfer_pair_id = $1",
                    local
                )
                .execute(&mut *tx)
                .await?;
            }
            Some(_) => {}
        }
        let changed = sqlx::query!(
            "UPDATE entry SET account_id = $2, kind = $3, amount = $4, currency = $5, occurred_at = $6,
                    time_known = false, category_id = $7, description = $8, external_ref = $9,
                    review_state = $10, latitude = $11, longitude = $12, fx_override = $13
             WHERE id = $1
               AND (account_id, kind, amount, currency, occurred_at, time_known, category_id,
                    description, external_ref, review_state, latitude, longitude, fx_override)
                   IS DISTINCT FROM ($2, $3, $4, $5, $6, false, $7, $8, $9, $10, $11, $12, $13)",
            local,
            account,
            kind,
            p.amount,
            cur,
            at,
            category,
            p.description,
            p.external_ref,
            p.review_state,
            lat,
            lon,
            p.crc_per_usd
        )
        .execute(&mut *tx)
        .await?
        .rows_affected()
            > 0;
        let have: Vec<Uuid> = sqlx::query_scalar!(
            "SELECT tag_id FROM entry_tag WHERE entry_id = $1 ORDER BY tag_id",
            local
        )
        .fetch_all(&mut *tx)
        .await?;
        let retag = have != tag_ids;
        if retag {
            sqlx::query!("DELETE FROM entry_tag WHERE entry_id = $1", local)
                .execute(&mut *tx)
                .await?;
        }
        (
            local,
            if changed || retag {
                "updated"
            } else {
                "unchanged"
            },
        )
    } else {
        let local = sqlx::query_scalar!(
            "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, time_known, category_id,
                    description, external_ref, review_state, latitude, longitude, fx_override, created_by)
             VALUES ($1, $2, $3, $4, $5, false, $6, $7, $8, $9, $10, $11, $12, $13) RETURNING id",
            account,
            kind,
            p.amount,
            cur,
            at,
            category,
            p.description,
            p.external_ref,
            p.review_state,
            lat,
            lon,
            p.crc_per_usd,
            ctx.user
        )
        .fetch_one(&mut *tx)
        .await?;
        link(tx, ctx.user, "entry", &p.source_id, local).await?;
        (local, "created")
    };
    if outcome != "unchanged" {
        for t in &tag_ids {
            sqlx::query!(
                "INSERT INTO entry_tag (entry_id, tag_id) VALUES ($1, $2) ON CONFLICT DO NOTHING",
                local,
                t
            )
            .execute(&mut *tx)
            .await?;
        }
    }
    if p.kind == Kind::Transfer {
        pair_legs(tx, local, &p).await?;
    }
    bump(counts, "entries", outcome);
    Ok(())
}

/// Links this leg with its already-imported counterpart, both ways in this transaction (the
/// deferred check sees them at commit). A counterpart that never arrives leaves one leg alone.
async fn pair_legs(tx: &mut PgConnection, me: Uuid, p: &Planned) -> Result<(), Fail> {
    let Some(other_src) = &p.pair else {
        return Ok(());
    };
    let Some(other) = mapped(tx, "entry", other_src).await? else {
        return Ok(());
    };
    let legs = sqlx::query!(
        "SELECT e.id, e.transfer_pair_id, e.amount, e.kind FROM entry e
         JOIN account a ON a.id = e.account_id AND a.owner_id = pw_uid()
         WHERE e.id = ANY($1)",
        &[me, other]
    )
    .fetch_all(&mut *tx)
    .await?;
    let leg = |id| legs.iter().find(|l| l.id == id);
    if let (Some(a), Some(b)) = (leg(me), leg(other))
        && a.kind == "transfer"
        && b.kind == "transfer"
        && a.transfer_pair_id.is_none()
        && b.transfer_pair_id.is_none()
        && a.amount.is_sign_negative() != b.amount.is_sign_negative()
    {
        sqlx::query!(
            "UPDATE entry SET transfer_pair_id = $2 WHERE id = $1",
            me,
            other
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!(
            "UPDATE entry SET transfer_pair_id = $2 WHERE id = $1",
            other,
            me
        )
        .execute(&mut *tx)
        .await?;
    }
    Ok(())
}

async fn category_for(
    tx: &mut PgConnection,
    ctx: &Ctx,
    p: &Planned,
    counts: &mut Value,
) -> Result<Option<Uuid>, Fail> {
    let Some(src) = &p.category else {
        return Ok(None);
    };
    let kind = p.kind.as_str();
    Ok(match ctx.maps.categories.get(src) {
        Some((id, k, _)) if k == kind => Some(*id),
        // Kind differs from the entry's: the same-name category of the right kind.
        Some((_, _, name)) => Some(find_or_insert(tx, ctx.user, Some(kind), name).await?.0),
        // `system` categories have no counterpart: the entry stays uncategorised.
        None if ctx.cat_type.get(src).is_some_and(|t| t == "system") => None,
        None => {
            bump(counts, "entries", "unknown_category");
            Some(
                find_or_insert(tx, ctx.user, Some(kind), "Imported")
                    .await?
                    .0,
            )
        }
    })
}

fn check_merges(cats: &[Category], merges: &[Merge]) -> Result<(), &'static str> {
    let ty: HashMap<&str, &str> = cats
        .iter()
        .map(|c| (c.id.as_str(), c.r#type.as_str()))
        .collect();
    let froms: HashSet<&str> = merges.iter().map(|m| m.from.as_str()).collect();
    let ok = froms.len() == merges.len()
        && merges.iter().all(|m| {
            m.from != m.into
                && !froms.contains(m.into.as_str())
                && cats.iter().any(|c| {
                    c.id == m.into && !display_name(&c.name, c.name_override.as_deref()).is_empty()
                })
                && matches!(
                    (ty.get(m.from.as_str()), ty.get(m.into.as_str())),
                    (Some(a), Some(b)) if a == b && matches!(*a, "expense" | "income")
                )
        });
    if ok { Ok(()) } else { Err("invalid_merge") }
}

async fn link(
    tx: &mut PgConnection,
    user: Uuid,
    kind: &str,
    source_id: &str,
    local: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        "INSERT INTO source_ref (owner_id, kind, source_id, local_id) VALUES ($1, $2, $3, $4)
         ON CONFLICT (owner_id, kind, source_id) DO UPDATE SET local_id = EXCLUDED.local_id",
        user,
        kind,
        source_id,
        local
    )
    .execute(&mut *tx)
    .await?;
    Ok(())
}

async fn mapped(
    tx: &mut PgConnection,
    kind: &str,
    source_id: &str,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar!(
        "SELECT local_id FROM source_ref WHERE owner_id = pw_uid() AND kind = $1 AND source_id = $2",
        kind,
        source_id
    )
    .fetch_optional(&mut *tx)
    .await
}

async fn account(
    tx: &mut PgConnection,
    user: Uuid,
    a: &Account,
    counts: &mut Value,
) -> Result<(), Fail> {
    let name = cut(display_name(&a.name, a.name_override.as_deref()), 100);
    if name.is_empty() || !crate::money::CURRENCIES.contains(&a.currency.code.as_str()) {
        bump(counts, "accounts", "skipped");
        return Ok(());
    }
    let limit = a
        .limit
        .as_deref()
        .and_then(exact)
        .map(|d| d.round_dp(4))
        .filter(|d| d.abs() < rust_decimal::Decimal::from(10u64.pow(15)));
    let archived = a.status.as_deref().is_some_and(|s| s != "active");
    let order = a.order.unwrap_or(0);
    if let Some(local) = mapped(tx, "account", &a.id).await? {
        let n = sqlx::query!(
            "UPDATE account SET name = $2, balance_limit = $3, archived = $4, sort_order = $5
             WHERE id = $1 AND owner_id = pw_uid()
               AND (name, balance_limit, archived, sort_order) IS DISTINCT FROM ($2, $3, $4, $5)",
            local,
            name,
            limit,
            archived,
            order
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        let exists = n > 0
            || sqlx::query_scalar!(
                r#"SELECT count(*) AS "n!" FROM account WHERE id = $1 AND owner_id = pw_uid()"#,
                local
            )
            .fetch_one(&mut *tx)
            .await?
                > 0;
        // Deleted locally: stays deleted.
        bump(
            counts,
            "accounts",
            match (exists, n) {
                (false, _) => "skipped",
                (true, 0) => "unchanged",
                _ => "updated",
            },
        );
        return Ok(());
    }
    let local = sqlx::query_scalar!(
        "INSERT INTO account (owner_id, name, currency, type, balance_limit, archived, sort_order)
         VALUES ($1, $2, $3, 'other', $4, $5, $6) RETURNING id",
        user,
        name,
        a.currency.code,
        limit,
        archived,
        order
    )
    .fetch_one(&mut *tx)
    .await?;
    link(tx, user, "account", &a.id, local).await?;
    bump(counts, "accounts", "created");
    Ok(())
}

/// Existing local row by name, else a new one; `None` kind = tags.
async fn find_or_insert(
    tx: &mut PgConnection,
    user: Uuid,
    kind: Option<&str>,
    name: &str,
) -> Result<(Uuid, bool), sqlx::Error> {
    let found = match kind {
        Some(k) => {
            sqlx::query_scalar!(
                "SELECT id FROM category WHERE owner_id = pw_uid() AND kind = $1 AND lower(name) = lower($2)",
                k,
                name
            )
            .fetch_optional(&mut *tx)
            .await?
        }
        None => {
            sqlx::query_scalar!(
                "SELECT id FROM tag WHERE owner_id = pw_uid() AND lower(name) = lower($1)",
                name
            )
            .fetch_optional(&mut *tx)
            .await?
        }
    };
    if let Some(id) = found {
        return Ok((id, false));
    }
    let id = match kind {
        Some(k) => {
            sqlx::query_scalar!(
                "INSERT INTO category (owner_id, name, kind) VALUES ($1, $2, $3) RETURNING id",
                user,
                name,
                k
            )
            .fetch_one(&mut *tx)
            .await?
        }
        None => {
            sqlx::query_scalar!(
                "INSERT INTO tag (owner_id, name) VALUES ($1, $2) RETURNING id",
                user,
                name
            )
            .fetch_one(&mut *tx)
            .await?
        }
    };
    Ok((id, true))
}

async fn present(tx: &mut PgConnection, table_is_tag: bool, id: Uuid) -> Result<bool, sqlx::Error> {
    Ok(if table_is_tag {
        sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!" FROM tag WHERE id = $1 AND owner_id = pw_uid()"#,
            id
        )
        .fetch_one(&mut *tx)
        .await?
    } else {
        sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!" FROM category WHERE id = $1 AND owner_id = pw_uid()"#,
            id
        )
        .fetch_one(&mut *tx)
        .await?
    } > 0)
}

async fn catalog_categories(
    tx: &mut PgConnection,
    user: Uuid,
    cats: &[Category],
    merges: &[Merge],
    counts: &mut Value,
) -> Result<(), Fail> {
    let froms: HashSet<&str> = merges.iter().map(|m| m.from.as_str()).collect();
    let mut local: HashMap<&str, Uuid> = HashMap::new();
    for c in cats.iter().filter(|c| !froms.contains(c.id.as_str())) {
        let name = cut(display_name(&c.name, c.name_override.as_deref()), 60);
        // `system` categories (reconciliation, uncategorised) have local counterparts by kind.
        if name.is_empty() || !matches!(c.r#type.as_str(), "expense" | "income") {
            bump(counts, "categories", "skipped");
            continue;
        }
        if let Some(id) = mapped(tx, "category", &c.id).await?
            && present(tx, false, id).await?
        {
            local.insert(&c.id, id);
            bump(counts, "categories", "unchanged");
            continue;
        }
        let (id, created) = find_or_insert(tx, user, Some(&c.r#type), &name).await?;
        link(tx, user, "category", &c.id, id).await?;
        local.insert(&c.id, id);
        bump(
            counts,
            "categories",
            if created { "created" } else { "updated" },
        );
    }
    for m in merges {
        let Some(&into) = local.get(m.into.as_str()) else {
            continue;
        };
        let was = mapped(tx, "category", &m.from).await?;
        link(tx, user, "category", &m.from, into).await?;
        bump(
            counts,
            "categories",
            if was == Some(into) {
                "unchanged"
            } else {
                "updated"
            },
        );
    }
    Ok(())
}

async fn catalog_tags(
    tx: &mut PgConnection,
    user: Uuid,
    tags: &[Tag],
    counts: &mut Value,
) -> Result<(), Fail> {
    let markers = marker_tags(tags);
    for t in tags {
        if markers.unreviewed.contains(&t.id) || markers.guessed.contains(&t.id) {
            continue;
        }
        let name = cut(display_name(&t.name, t.name_override.as_deref()), 60);
        if name.is_empty() {
            bump(counts, "tags", "skipped");
            continue;
        }
        if let Some(id) = mapped(tx, "tag", &t.id).await?
            && present(tx, true, id).await?
        {
            bump(counts, "tags", "unchanged");
            continue;
        }
        let (id, created) = find_or_insert(tx, user, None, &name).await?;
        link(tx, user, "tag", &t.id, id).await?;
        bump(counts, "tags", if created { "created" } else { "updated" });
    }
    Ok(())
}

/// `(status, error, counts)` of a run, for the CLI.
pub async fn outcome(
    st: &AppState,
    user: Uuid,
    run_id: Uuid,
) -> Result<(String, Option<String>, Value), AppError> {
    let mut tx = as_user(&st.pool, user).await?;
    let r = sqlx::query!(
        "SELECT status, error, counts FROM import_run WHERE id = $1 AND owner_id = pw_uid()",
        run_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;
    Ok((r.status, r.error, r.counts))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{
        importer::mock::{self, Seen},
        secrets,
        testutil::{PW, make_user, state},
    };
    use sqlx::PgPool;

    #[test]
    fn local_noon_keeps_the_date() {
        let date = time::macros::date!(2026 - 10 - 31);
        assert_eq!(
            local_noon(date, "America/Costa_Rica").to_rfc3339(),
            "2026-10-31T18:00:00+00:00"
        );
        assert_eq!(
            local_noon(date, "Europe/Madrid").to_rfc3339(),
            "2026-10-31T11:00:00+00:00"
        );
        assert_eq!(
            local_noon(date, "Bad/Zone"),
            local_noon(date, "America/Costa_Rica")
        );
    }

    pub fn fixtures(name: &str) -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../import_ext/tests/fixtures")
            .join(name)
    }

    pub async fn setup(pool: PgPool, email: &str) -> (AppState, Uuid, Seen) {
        setup_dir(pool, email, &fixtures("recorded")).await
    }

    pub async fn setup_dir(
        pool: PgPool,
        email: &str,
        dir: &std::path::Path,
    ) -> (AppState, Uuid, Seen) {
        let mut st = state(pool);
        st.fx_allow_private = true;
        let (base, seen) = mock::serve(dir).await;
        st.import_url = Some(base);
        let u = make_user(&st, email, PW, false).await;
        secrets::put(&st, Some(u), "import_token", b"tok-canary-77")
            .await
            .unwrap();
        (st, u, seen)
    }

    fn m(from: &str, into: &str) -> Merge {
        Merge {
            from: from.into(),
            into: into.into(),
        }
    }

    /// Foreground run; returns (status, error, counts).
    async fn go(st: &AppState, u: Uuid, merges: Vec<Merge>) -> (String, Option<String>, Value) {
        let id = begin(st, u).await.unwrap();
        run(st.clone(), u, id, merges).await;
        outcome(st, u, id).await.unwrap()
    }

    async fn count(st: &AppState, u: Uuid, sql: &'static str) -> i64 {
        let mut tx = as_user(&st.pool, u).await.unwrap();
        // test-only raw SQL: row counts of a table chosen by the test
        sqlx::query_scalar(sql).fetch_one(&mut *tx).await.unwrap()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn catalog_stages_create_then_unchanged(pool: PgPool) {
        let (st, u, _) = setup(pool, "a@x.io").await;
        let (status, err, c) = go(&st, u, vec![]).await;
        assert_eq!((status.as_str(), err), ("done", None));
        // 25 accounts; 24 categories minus 2 `system`; 67 tags minus 4 marker ids.
        assert_eq!(c["accounts"]["created"], 25);
        assert_eq!(c["categories"]["created"], 22);
        assert_eq!(c["categories"]["skipped"], 2);
        assert_eq!(c["tags"]["created"], 63);
        let (_, _, c) = go(&st, u, vec![]).await;
        for k in ["accounts", "categories", "tags"] {
            assert_eq!(
                (c[k]["created"].as_i64(), c[k]["updated"].as_i64()),
                (Some(0), Some(0)),
                "{k}"
            );
        }
        assert_eq!(c["accounts"]["unchanged"], 25);
        assert_eq!(c["tags"]["unchanged"], 63);
        let n = count(&st, u, "SELECT count(*) FROM account").await;
        assert_eq!(n, 25);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn merge_maps_both_ids_to_one_category(pool: PgPool) {
        let (st, u, _) = setup(pool, "a@x.io").await;
        // 12 and 13 are both expense categories.
        let (status, _, c) = go(&st, u, vec![m("12", "13")]).await;
        assert_eq!(status, "done");
        assert_eq!(c["categories"]["created"], 21);
        let n = count(
            &st,
            u,
            "SELECT count(DISTINCT local_id) FROM source_ref WHERE kind = 'category' AND source_id IN ('12','13')",
        )
        .await;
        assert_eq!(n, 1);
        // Rerunning with the same merge changes nothing.
        let (_, _, c) = go(&st, u, vec![m("12", "13")]).await;
        assert_eq!(c["categories"]["updated"], 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn invalid_merges_fail_the_run(pool: PgPool) {
        let (st, u, _) = setup(pool, "a@x.io").await;
        let bad = [
            vec![m("12", "7")],                 // expense into income
            vec![m("12", "13"), m("13", "15")], // chain
            vec![m("12", "999")],               // unknown
            vec![m("12", "13"), m("12", "15")], // duplicate from
            vec![m("12", "12")],                // onto itself
            vec![m("5", "6")],                  // system types
        ];
        for merges in bad {
            let (status, err, _) = go(&st, u, merges).await;
            assert_eq!(
                (status.as_str(), err.as_deref()),
                ("failed", Some("invalid_merge"))
            );
        }
        assert_eq!(count(&st, u, "SELECT count(*) FROM account").await, 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn existing_local_category_is_reused(pool: PgPool) {
        let (st, u, _) = setup(pool, "a@x.io").await;
        let mut tx = as_user(&st.pool, u).await.unwrap();
        let mine = sqlx::query_scalar!(
            "INSERT INTO category (owner_id, name, kind) VALUES ($1, 'SALARIO', 'income') RETURNING id",
            u
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let (_, _, c) = go(&st, u, vec![]).await;
        assert_eq!(c["categories"]["updated"], 1);
        // Shared (system) + SALARIO + 21 new expense/income categories.
        assert_eq!(
            count(&st, u, "SELECT count(*) FROM category WHERE NOT is_system").await,
            22
        );
        let mut tx = as_user(&st.pool, u).await.unwrap();
        let m = mapped(&mut tx, "category", "11").await.unwrap();
        assert_eq!(m, Some(mine));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn deleted_account_is_not_recreated(pool: PgPool) {
        let (st, u, _) = setup(pool, "a@x.io").await;
        go(&st, u, vec![]).await;
        let mut tx = as_user(&st.pool, u).await.unwrap();
        let gone = mapped(&mut tx, "account", "3").await.unwrap().unwrap();
        sqlx::query!("DELETE FROM account WHERE id = $1", gone)
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let (_, _, c) = go(&st, u, vec![]).await;
        assert_eq!(c["accounts"]["skipped"], 1);
        assert_eq!(c["accounts"]["created"], 0);
        assert_eq!(count(&st, u, "SELECT count(*) FROM account").await, 24);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn account_changes_flow_through_on_rerun(pool: PgPool) {
        let (st, u, _) = setup(pool, "a@x.io").await;
        go(&st, u, vec![]).await;
        let mut tx = as_user(&st.pool, u).await.unwrap();
        let id = mapped(&mut tx, "account", "2").await.unwrap().unwrap();
        sqlx::query!("UPDATE account SET name = 'Renamed' WHERE id = $1", id)
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let (_, _, c) = go(&st, u, vec![]).await;
        assert_eq!(
            (
                c["accounts"]["updated"].as_i64(),
                c["accounts"]["unchanged"].as_i64()
            ),
            (Some(1), Some(24))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn stale_running_run_does_not_block(pool: PgPool) {
        let (st, u, _) = setup(pool, "a@x.io").await;
        let mut tx = as_user(&st.pool, u).await.unwrap();
        let old = sqlx::query_scalar!(
            "INSERT INTO import_run (owner_id, updated_at) VALUES ($1, now() - interval '11 minutes') RETURNING id",
            u
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let id = begin(&st, u).await.unwrap();
        assert_ne!(id, old);
        let (status, err, _) = outcome(&st, u, old).await.unwrap();
        assert_eq!(
            (status.as_str(), err.as_deref()),
            ("failed", Some("interrupted"))
        );
        // A fresh running run does block.
        assert_eq!(
            begin(&st, u).await.unwrap_err(),
            AppError::Conflict("import_running")
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn flipped_run_cannot_be_overwritten_and_stops(pool: PgPool) {
        let (st, u, _) = setup(pool, "a@x.io").await;
        let id = begin(&st, u).await.unwrap();
        let mut tx = as_user(&st.pool, u).await.unwrap();
        // Heartbeat keeps a long run fresh: updated_at moves forward.
        sqlx::query!(
            "UPDATE import_run SET updated_at = now() - interval '9 minutes' WHERE id = $1",
            id
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        heartbeat(&mut tx, id).await.unwrap();
        let age = sqlx::query_scalar!(
            r#"SELECT (now() - updated_at < interval '1 minute') AS "fresh!" FROM import_run WHERE id = $1"#,
            id
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert!(age);
        // Flipped by another start: the worker's heartbeat fails and its finish is a no-op.
        sqlx::query!(
            "UPDATE import_run SET status = 'failed', error = 'interrupted' WHERE id = $1",
            id
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        assert_eq!(
            heartbeat(&mut tx, id).await.err().map(|f| f.code),
            Some("interrupted")
        );
        tx.commit().await.unwrap();
        run(st.clone(), u, id, vec![]).await;
        let (status, err, _) = outcome(&st, u, id).await.unwrap();
        assert_eq!(
            (status.as_str(), err.as_deref()),
            ("failed", Some("interrupted"))
        );
        assert_eq!(count(&st, u, "SELECT count(*) FROM account").await, 0);
    }

    #[test]
    fn merge_into_unnamed_category_is_refused() {
        let cat = |id: &str, name: &str| Category {
            id: id.into(),
            name: name.into(),
            name_override: None,
            r#type: "expense".into(),
        };
        let cats = [cat("1", "A"), cat("2", "  ")];
        assert!(check_merges(&cats, &[m("1", "2")]).is_err());
        assert!(check_merges(&cats, &[m("2", "1")]).is_ok());
    }

    // ---- entries stage ----

    use chrono::{Datelike, NaiveDate};
    use import_ext::{
        plan::{Kind, Planned, plan_entry},
        source::{Account as SAccount, Entry, Tag as STag},
    };
    use rust_decimal::Decimal;
    use std::path::Path;

    fn read<T: serde::de::DeserializeOwned>(dir: &Path, name: &str) -> T {
        serde_json::from_slice(&std::fs::read(dir.join(name)).unwrap()).unwrap()
    }

    /// Copy of a fixture dir that a test may edit.
    fn scratch(from: &str) -> std::path::PathBuf {
        let to = std::env::temp_dir().join(format!("pw-run-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&to).unwrap();
        for f in std::fs::read_dir(fixtures(from)).unwrap() {
            let f = f.unwrap().path();
            std::fs::copy(&f, to.join(f.file_name().unwrap())).unwrap();
        }
        to
    }

    fn today() -> NaiveDate {
        chrono::Utc::now()
            .with_timezone(&chrono_tz::America::Costa_Rica)
            .date_naive()
    }

    /// What the importer should produce, planned independently of the DB.
    fn expected(dir: &Path) -> Vec<Planned> {
        let accounts: Vec<SAccount> = read(dir, "accounts.json");
        let tags: Vec<STag> = read(dir, "tags.json");
        let entries: Vec<Entry> = read(dir, "entries.json");
        let main = read::<import_ext::source::Me>(dir, "me.json").currency.main;
        let m = marker_tags(&tags);
        entries
            .iter()
            .filter_map(|e| {
                let cur = &accounts.iter().find(|a| a.id == e.account)?.currency.code;
                plan_entry(e, cur, &main, crate::chrono_bridge::date_in(today()), &m).ok()
            })
            .collect()
    }

    async fn local_of(st: &AppState, u: Uuid, kind: &'static str, sid: &str) -> Uuid {
        let mut tx = as_user(&st.pool, u).await.unwrap();
        mapped(&mut tx, kind, sid).await.unwrap().unwrap()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn legacy_import_sends_no_entry_notices(pool: PgPool) {
        let (st, u, _) = setup(pool, "a@x.io").await;
        sqlx::query("UPDATE app_user SET notify_entries = true WHERE id = $1")
            .bind(u)
            .execute(&st.pool)
            .await
            .unwrap();
        let (status, err, c) = go(&st, u, vec![]).await;
        assert_eq!((status.as_str(), err), ("done", None));
        assert!(c["entries"]["created"].as_i64() > Some(0));
        assert_eq!(count(&st, u, "SELECT count(*) FROM notification").await, 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn entries_import_matches_fixture(pool: PgPool) {
        let (st, u, _) = setup(pool, "a@x.io").await;
        let (status, err, c) = go(&st, u, vec![]).await;
        assert_eq!((status.as_str(), err), ("done", None));
        let want = expected(&fixtures("recorded"));
        assert_eq!(c["entries"]["created"], want.len());
        let accounts: Vec<SAccount> = read(&fixtures("recorded"), "accounts.json");
        for a in &accounts {
            let mine: Vec<&Planned> = want.iter().filter(|p| p.account == a.id).collect();
            let sum: Decimal = mine.iter().map(|p| p.amount).sum();
            let acc = local_of(&st, u, "account", &a.id).await;
            let mut tx = as_user(&st.pool, u).await.unwrap();
            let n = sqlx::query_scalar!(
                r#"SELECT count(*) AS "n!" FROM entry WHERE account_id = $1"#,
                acc
            )
            .fetch_one(&mut *tx)
            .await
            .unwrap();
            let bal = sqlx::query_scalar!("SELECT pw_account_balance($1)", acc)
                .fetch_one(&mut *tx)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(n, mine.len() as i64, "count of account {}", a.id);
            assert_eq!(bal, sum, "balance of account {}", a.id);
        }
        let n_of = |f: fn(&Planned) -> bool| want.iter().filter(|p| f(p)).count() as i64;
        let mut tx = as_user(&st.pool, u).await.unwrap();
        let r = sqlx::query!(
            r#"SELECT
                 count(*) FILTER (WHERE kind = 'adjustment' AND category_id IS NULL) AS "adj!",
                 count(*) FILTER (WHERE review_state = 'unreviewed') AS "unrev!",
                 count(*) FILTER (WHERE review_state = 'guessed') AS "guess!",
                 count(*) FILTER (WHERE external_ref IS NOT NULL) AS "ext!",
                 count(*) FILTER (WHERE latitude IS NOT NULL) AS "loc!",
                 count(*) FILTER (WHERE fx_override IS NOT NULL) AS "fx!",
                 count(*) FILTER (WHERE NOT time_known) AS "unknown_time!",
                 count(*) AS "all!"
               FROM entry"#
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert_eq!(r.adj, n_of(|p| p.kind == Kind::Adjustment));
        assert_eq!(r.unrev, n_of(|p| p.review_state == "unreviewed"));
        assert_eq!(r.guess, n_of(|p| p.review_state == "guessed"));
        assert_eq!(r.ext, n_of(|p| p.external_ref.is_some()));
        assert_eq!(r.loc, n_of(|p| p.location.is_some()));
        assert_eq!(r.fx, n_of(|p| p.crc_per_usd.is_some()));
        assert_eq!(r.unknown_time, r.all);
        assert!(r.adj > 0 && r.unrev > 0 && r.ext > 0 && r.fx > 0);
        let auto = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!" FROM tag WHERE lower(name) LIKE 'auto-%'"#
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert_eq!(auto, 0);
        // Every entry shows its source date.
        let rows = sqlx::query!(
            "SELECT s.source_id, e.occurred_at FROM source_ref s JOIN entry e ON e.id = s.local_id
             WHERE s.kind = 'entry'"
        )
        .fetch_all(&mut *tx)
        .await
        .unwrap();
        assert_eq!(rows.len(), want.len());
        for row in rows {
            let p = want.iter().find(|p| p.source_id == row.source_id).unwrap();
            assert_eq!(
                crate::state::fmt_local_date(row.occurred_at, "America/Costa_Rica"),
                crate::chrono_bridge::date_out(p.date)
                    .format("%d/%m/%y")
                    .to_string()
            );
        }
    }

    /// The fixture's own balances and monthly category sums, reproduced from the local ledger.
    #[sqlx::test(migrations = "../../migrations")]
    async fn recorded_fixture_reconciles(pool: PgPool) {
        let (st, u, _) = setup(pool, "a@x.io").await;
        go(&st, u, vec![]).await;
        let dir = fixtures("recorded");
        let accounts: Vec<SAccount> = read(&dir, "accounts.json");
        let mut worst = Decimal::ZERO;
        for a in &accounts {
            let acc = local_of(&st, u, "account", &a.id).await;
            let mut tx = as_user(&st.pool, u).await.unwrap();
            let bal = sqlx::query_scalar!("SELECT pw_account_balance($1)", acc)
                .fetch_one(&mut *tx)
                .await
                .unwrap()
                .unwrap();
            let want = exact(a.balance.as_deref().unwrap()).unwrap();
            worst = worst.max((bal - want).abs());
            println!("balance diff {}: {}", a.id, (bal - want).abs());
        }
        println!("worst balance diff: {worst}");
        assert!(worst.is_zero(), "balance diff {worst}");

        let sums: std::collections::BTreeMap<String, Vec<import_ext::source::CategorySum>> =
            read(&dir, "category_sums.json");
        let cats: Vec<Category> = read(&dir, "categories.json");
        let mut want: HashMap<(String, Option<Uuid>, &str), Decimal> = HashMap::new();
        for (month, rows) in &sums {
            for r in rows {
                if r.category == "reconciliation" {
                    continue;
                }
                let is_system = cats
                    .iter()
                    .any(|c| c.id == r.category && c.r#type == "system");
                let local = if is_system {
                    None
                } else {
                    Some(local_of(&st, u, "category", &r.category).await)
                };
                for (kind, s) in [("expense", &r.expenses), ("income", &r.incomes)] {
                    if let Some(s) = s {
                        *want.entry((month.clone(), local, kind)).or_default() +=
                            exact(&s.sum).unwrap();
                    }
                }
            }
        }
        let mut tx = as_user(&st.pool, u).await.unwrap();
        let rows = sqlx::query!(
            r#"SELECT to_char(e.occurred_at AT TIME ZONE 'America/Costa_Rica', 'YYYY-MM') AS "month!",
                      e.category_id, e.kind,
                      sum(round(pw_convert(e.amount, e.currency, 'CRC', e.occurred_at, e.fx_override), 2)) AS "sum!"
               FROM entry e WHERE e.kind IN ('expense', 'income') GROUP BY 1, 2, 3"#
        )
        .fetch_all(&mut *tx)
        .await
        .unwrap();
        let got: HashMap<(String, Option<Uuid>, &str), Decimal> = rows
            .into_iter()
            .filter(|r| sums.contains_key(&r.month))
            .map(|r| {
                let k = if r.kind == "expense" {
                    "expense"
                } else {
                    "income"
                };
                ((r.month, r.category_id, k), r.sum.abs())
            })
            .collect();
        assert!(want.len() > 20);
        let mut off: Vec<_> = want
            .iter()
            .filter(|(k, v)| got.get(*k) != Some(*v))
            .map(|(k, v)| (k.clone(), *v, got.get(k).copied()))
            .collect();
        off.sort();
        println!("cells {} mismatches {off:?}", want.len());
        assert_eq!(got.len(), want.len());
        assert!(off.is_empty(), "{off:?}");
    }

    async fn dump(st: &AppState, u: Uuid) -> String {
        let mut tx = as_user(&st.pool, u).await.unwrap();
        let mut out = String::new();
        for r in sqlx::query!(
            "SELECT e.account_id, e.kind, e.amount::text AS amount, e.currency, e.occurred_at::text AS at,
                    e.time_known, e.category_id, e.description, e.external_ref, e.review_state,
                    e.latitude::text AS lat, e.fx_override::text AS fx, e.transfer_pair_id,
                    (SELECT string_agg(t.tag_id::text, ',' ORDER BY t.tag_id) FROM entry_tag t WHERE t.entry_id = e.id) AS tags,
                    e.id
             FROM entry e ORDER BY e.id"
        )
        .fetch_all(&mut *tx)
        .await
        .unwrap()
        {
            out += &format!("{r:?}\n");
        }
        for r in sqlx::query!("SELECT kind, source_id, local_id FROM source_ref ORDER BY 1, 2")
            .fetch_all(&mut *tx)
            .await
            .unwrap()
        {
            out += &format!("{r:?}\n");
        }
        for r in sqlx::query!("SELECT id, name FROM account UNION ALL SELECT id, name FROM category UNION ALL SELECT id, name FROM tag ORDER BY 1")
            .fetch_all(&mut *tx)
            .await
            .unwrap()
        {
            out += &format!("{r:?}\n");
        }
        out
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn second_run_changes_nothing(pool: PgPool) {
        let (st, u, _) = setup(pool, "a@x.io").await;
        go(&st, u, vec![]).await;
        let before = dump(&st, u).await;
        let (_, _, c) = go(&st, u, vec![]).await;
        for k in ["accounts", "categories", "tags", "entries"] {
            assert_eq!(
                (c[k]["created"].as_i64(), c[k]["updated"].as_i64()),
                (Some(0), Some(0)),
                "{k}"
            );
        }
        assert!(c["entries"]["unchanged"].as_i64().unwrap() > 200);
        assert_eq!(dump(&st, u).await, before);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn source_change_updates_entry(pool: PgPool) {
        let dir = scratch("recorded");
        let (st, u, _) = setup_dir(pool, "a@x.io", &dir).await;
        go(&st, u, vec![]).await;
        let mut es: Vec<Value> = read(&dir, "entries.json");
        es[0]["amount"] = serde_json::from_str("-1.25").unwrap();
        let tags: Vec<STag> = read(&dir, "tags.json");
        let plain = tags.iter().find(|t| t.name.starts_with("tag ")).unwrap();
        es[1]["tags"] = json!([plain.id]);
        std::fs::write(dir.join("entries.json"), serde_json::to_vec(&es).unwrap()).unwrap();
        let (_, _, c) = go(&st, u, vec![]).await;
        assert_eq!(c["entries"]["updated"], 2);
        let id = local_of(&st, u, "entry", es[0]["id"].as_str().unwrap()).await;
        let id2 = local_of(&st, u, "entry", es[1]["id"].as_str().unwrap()).await;
        let tag = local_of(&st, u, "tag", &plain.id).await;
        let mut tx = as_user(&st.pool, u).await.unwrap();
        let a = sqlx::query_scalar!("SELECT amount FROM entry WHERE id = $1", id)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(a, "-1.25".parse::<Decimal>().unwrap());
        let t = sqlx::query_scalar!("SELECT tag_id FROM entry_tag WHERE entry_id = $1", id2)
            .fetch_all(&mut *tx)
            .await
            .unwrap();
        assert_eq!(t, vec![tag]);
    }

    /// A purge keeps `source_ref`, so the next import treats purged entries as deleted locally.
    async fn purge_then_rerun(pool: PgPool, one_account: bool) {
        let (st, u, _) = setup(pool, "a@x.io").await;
        go(&st, u, vec![]).await;
        let total = count(&st, u, "SELECT count(*) FROM entry").await;
        // the account with the most entries
        let mut tx = as_user(&st.pool, u).await.unwrap();
        let acc = sqlx::query_scalar!(
            r#"SELECT account_id AS "a!" FROM entry GROUP BY 1 ORDER BY count(*) DESC, 1 LIMIT 1"#
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        let p = crate::routes::purge::delete_movements(&mut tx, u, one_account.then_some(acc))
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert!(p.movements > 0);
        let left = count(&st, u, "SELECT count(*) FROM entry").await;
        assert_eq!(left == 0, !one_account);
        assert!(left < total);
        let (status, _, c) = go(&st, u, vec![]).await;
        assert_eq!(status, "done");
        assert_eq!(c["entries"]["created"], 0, "{c}");
        assert!(c["entries"]["skipped_deleted"].as_i64().unwrap() > 0);
        assert_eq!(count(&st, u, "SELECT count(*) FROM entry").await, left);
        assert_eq!(count(&st, u, "SELECT count(*) FROM account").await, 25);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn purged_all_movements_are_not_imported_again(pool: PgPool) {
        purge_then_rerun(pool, false).await;
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn purged_account_movements_are_not_imported_again(pool: PgPool) {
        purge_then_rerun(pool, true).await;
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn rerun_respects_local_deletes_and_splits(pool: PgPool) {
        let (st, u, _) = setup(pool, "a@x.io").await;
        go(&st, u, vec![]).await;
        let want = expected(&fixtures("recorded"));
        let pick = |i: usize| {
            want.iter()
                .filter(|p| p.kind == Kind::Expense)
                .nth(i)
                .unwrap()
                .source_id
                .clone()
        };
        let (del, split, edit) = (pick(0), pick(1), pick(2));
        let (del_l, split_l, edit_l) = (
            local_of(&st, u, "entry", &del).await,
            local_of(&st, u, "entry", &split).await,
            local_of(&st, u, "entry", &edit).await,
        );
        let mut tx = as_user(&st.pool, u).await.unwrap();
        sqlx::query!("DELETE FROM entry WHERE id = $1", del_l)
            .execute(&mut *tx)
            .await
            .unwrap();
        for half in [true, false] {
            sqlx::query!(
                "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, split_parent_id, created_by)
                 SELECT account_id, kind, CASE WHEN $2 THEN round(amount / 2, 2) ELSE amount - round(amount / 2, 2) END,
                        currency, occurred_at, id, created_by
                 FROM entry WHERE id = $1",
                split_l,
                half
            )
            .execute(&mut *tx)
            .await
            .unwrap();
        }
        sqlx::query!(
            "UPDATE entry SET description = 'mine' WHERE id = $1",
            edit_l
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let (_, _, c) = go(&st, u, vec![]).await;
        let e = &c["entries"];
        assert_eq!(
            (
                e["created"].as_i64(),
                e["skipped_deleted"].as_i64(),
                e["skipped_split"].as_i64(),
                e["updated"].as_i64()
            ),
            (Some(0), Some(1), Some(1), Some(1))
        );
        let mut tx = as_user(&st.pool, u).await.unwrap();
        let gone =
            sqlx::query_scalar!(r#"SELECT count(*) AS "n!" FROM entry WHERE id = $1"#, del_l)
                .fetch_one(&mut *tx)
                .await
                .unwrap();
        let parts = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!" FROM entry WHERE split_parent_id = $1"#,
            split_l
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        let d = sqlx::query_scalar!("SELECT description FROM entry WHERE id = $1", edit_l)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!((gone, parts), (0, 2));
        assert_ne!(d, "mine");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn failed_midway_rerun_has_no_duplicates(pool: PgPool) {
        use crate::importer::mock::Script;
        let (st, u, seen) = setup(pool, "a@x.io").await;
        // accounts, categories, tags, me, 6 empty years, 2026 page 0 pass; page 1 fails.
        {
            let mut q = seen.script.lock().unwrap();
            q.extend((0..11).map(|_| Script::Pass));
            q.push_back(Script::Status(500, None));
        }
        let (status, err, c) = go(&st, u, vec![]).await;
        assert_eq!(
            (status.as_str(), err.as_deref()),
            ("failed", Some("import_unavailable"))
        );
        assert_eq!(c["entries"]["created"], 200);
        let (status, err, c) = go(&st, u, vec![]).await;
        assert_eq!((status.as_str(), err), ("done", None));
        let want = expected(&fixtures("recorded")).len() as i64;
        assert_eq!(c["entries"]["created"].as_i64().unwrap() + 200, want);
        assert_eq!(count(&st, u, "SELECT count(*) FROM entry").await, want);
        assert_eq!(
            count(
                &st,
                u,
                "SELECT count(*) FROM source_ref WHERE kind = 'entry'"
            )
            .await,
            want
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn synthetic_edge_cases(pool: PgPool) {
        let dir = scratch("synthetic");
        let mut es: Vec<Value> = read(&dir, "entries.json");
        let usd = |id: &str, amount: &str, acc: &str, other: (&str, &str)| {
            let cur = if acc == "3" { "USD" } else { "CRC" };
            json!({"id": id, "amount": serde_json::from_str::<Value>(amount).unwrap(),
                   "currency": {"code": cur, "main_rate": 1}, "date": "2026-01-06", "account": acc,
                   "transaction": {"id": other.0, "account": other.1}})
        };
        es.push(usd("9", "-10", "3", ("10", "1")));
        es.push(usd("10", "5000", "1", ("9", "3")));
        // income-typed amount in an expense category.
        es.push(
            json!({"id": "11", "amount": 70, "currency": {"code": "CRC", "main_rate": 1},
                       "date": "2026-01-06", "account": "1", "category": "1"}),
        );
        std::fs::write(dir.join("entries.json"), serde_json::to_vec(&es).unwrap()).unwrap();
        let (st, u, _) = setup_dir(pool, "a@x.io", &dir).await;
        let (status, err, c) = go(&st, u, vec![]).await;
        assert_eq!((status.as_str(), err), ("done", None));
        let e = &c["entries"];
        // Plain 1, transfer legs 2+3, USD-in-CRC 4, adjustment 5, occurrence 6-1, legs 9+10, 11.
        assert_eq!(e["created"], 9);
        assert_eq!(e["template"], 1);
        assert_eq!(e["truncated"], 0);
        let mut tx = as_user(&st.pool, u).await.unwrap();
        let q = |sid: &'static str| local_of(&st, u, "entry", sid);
        let (a, b) = (q("9").await, q("10").await);
        let r = sqlx::query!(
            "SELECT e.amount, e.currency, e.transfer_pair_id, p.transfer_pair_id AS back
             FROM entry e JOIN entry p ON p.id = e.transfer_pair_id WHERE e.id = $1",
            a
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert_eq!(r.amount, Decimal::from(-10));
        assert_eq!(
            (r.currency.as_str(), r.transfer_pair_id, r.back),
            ("USD", Some(b), Some(a))
        );
        let amt = sqlx::query_scalar!("SELECT amount FROM entry WHERE id = $1", b)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(amt, Decimal::from(5000));
        // CRC account, USD entry: divides by the rate.
        let cross = q("4").await;
        let amt = sqlx::query_scalar!("SELECT amount FROM entry WHERE id = $1", cross)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        assert_eq!(amt, "-4761.90".parse::<Decimal>().unwrap());
        // Category of the other kind: same-name income category.
        let inc = q("11").await;
        let r = sqlx::query!(
            "SELECT c.name, c.kind FROM entry e JOIN category c ON c.id = e.category_id WHERE e.id = $1",
            inc
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert_eq!((r.name.as_str(), r.kind.as_str()), ("Other", "income"));
        // Locations and markers of entry 1.
        let one = q("1").await;
        let r = sqlx::query!(
            "SELECT latitude, external_ref, review_state, description FROM entry WHERE id = $1",
            one
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        assert_eq!(r.latitude, Some("9.9325".parse::<Decimal>().unwrap()));
        assert_eq!(r.external_ref.as_deref(), Some("0a1b2c3d"));
        assert_eq!(
            (r.review_state.as_str(), r.description.as_str()),
            ("unreviewed", "Market")
        );
        // Not imported: template and (unfetched) future.
        assert_eq!(
            count(
                &st,
                u,
                "SELECT count(*) FROM source_ref WHERE kind = 'entry' AND source_id IN ('6-0T','7')"
            )
            .await,
            0
        );
    }

    fn edit_entries(dir: &Path, f: impl FnOnce(&mut Vec<Value>)) {
        let mut es: Vec<Value> = read(dir, "entries.json");
        f(&mut es);
        std::fs::write(dir.join("entries.json"), serde_json::to_vec(&es).unwrap()).unwrap();
    }

    async fn pair_of(st: &AppState, u: Uuid, sid: &str) -> Option<Uuid> {
        let id = local_of(st, u, "entry", sid).await;
        let mut tx = as_user(&st.pool, u).await.unwrap();
        sqlx::query_scalar!("SELECT transfer_pair_id FROM entry WHERE id = $1", id)
            .fetch_one(&mut *tx)
            .await
            .unwrap()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn transfer_changes_at_the_source_do_not_kill_the_import(pool: PgPool) {
        let dir = scratch("synthetic");
        let (st, u, _) = setup_dir(pool, "a@x.io", &dir).await;
        go(&st, u, vec![]).await;
        assert!(pair_of(&st, u, "2").await.is_some());
        let original: Vec<Value> = read(&dir, "entries.json");
        let leg = |es: &mut Vec<Value>| es.iter().position(|e| e["id"] == "3").unwrap();

        // transfer -> plain expense
        edit_entries(&dir, |es| {
            let i = leg(es);
            es[i].as_object_mut().unwrap().remove("transaction");
            es[i]["category"] = json!("1");
        });
        let (status, err, c) = go(&st, u, vec![]).await;
        assert_eq!((status.as_str(), err), ("done", None));
        assert_eq!(c["entries"]["updated"], 1);
        assert_eq!(pair_of(&st, u, "2").await, None);
        assert_eq!(c["entries"]["unpaired"], 1);

        // plain -> transfer again
        std::fs::write(
            dir.join("entries.json"),
            serde_json::to_vec(&original).unwrap(),
        )
        .unwrap();
        let (status, _, c) = go(&st, u, vec![]).await;
        assert_eq!(status, "done");
        assert_eq!(c["entries"]["unpaired"], 0);
        let (a, b) = (
            local_of(&st, u, "entry", "2").await,
            local_of(&st, u, "entry", "3").await,
        );
        assert_eq!(pair_of(&st, u, "2").await, Some(b));
        assert_eq!(pair_of(&st, u, "3").await, Some(a));

        // one leg flips sign: same sign as its partner, so they cannot stay paired
        edit_entries(&dir, |es| {
            let i = leg(es);
            es[i]["amount"] = json!(100);
        });
        let (status, _, c) = go(&st, u, vec![]).await;
        assert_eq!(status, "done");
        assert_eq!(c["entries"]["unpaired"], 2);
        assert_eq!(pair_of(&st, u, "2").await, None);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn one_sided_transfer_is_counted(pool: PgPool) {
        let dir = scratch("synthetic");
        edit_entries(&dir, |es| es.retain(|e| e["id"] != "3"));
        let (st, u, _) = setup_dir(pool, "a@x.io", &dir).await;
        let (status, _, c) = go(&st, u, vec![]).await;
        assert_eq!(status, "done");
        assert_eq!(c["entries"]["unpaired"], 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn entries_before_joined_are_imported(pool: PgPool) {
        let dir = scratch("synthetic");
        edit_entries(&dir, |es| {
            es.push(
                json!({"id": "20", "amount": -5, "currency": {"code": "CRC", "main_rate": 1},
                           "date": "2015-03-04", "account": "1", "category": "1"}),
            );
        });
        let (st, u, _) = setup_dir(pool, "a@x.io", &dir).await;
        let (_, _, c) = go(&st, u, vec![]).await;
        assert_eq!(c["entries"]["created"], 7);
        local_of(&st, u, "entry", "20").await;
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn repeating_next_link_stops_the_run(pool: PgPool) {
        let (st, u, seen) = setup(pool, "a@x.io").await;
        *seen.self_link.lock().unwrap() = true;
        let (status, err, _) = go(&st, u, vec![]).await;
        assert_eq!(
            (status.as_str(), err.as_deref()),
            ("failed", Some("import_unavailable"))
        );
    }

    // ---- diff report ----

    async fn last_report(st: &AppState, u: Uuid) -> Value {
        let mut tx = as_user(&st.pool, u).await.unwrap();
        sqlx::query_scalar!(
            "SELECT report FROM import_run WHERE owner_id = pw_uid() ORDER BY started_at DESC LIMIT 1"
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap()
        .expect("run has a report")
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn report_is_clean_on_recorded_fixture(pool: PgPool) {
        let (st, u, _) = setup(pool, "a@x.io").await;
        let (status, _, c) = go(&st, u, vec![]).await;
        assert_eq!(status, "done");
        let r = last_report(&st, u).await;
        assert_eq!(r["balances"].as_array().unwrap().len(), 25);
        assert_eq!(r["entry_counts"].as_array().unwrap().len(), 25);
        assert_eq!(r["main"], "CRC");
        assert_eq!(r["months"]["mismatches"], json!([]), "{r}");
        assert_eq!(r["ok"], true, "{r}");
        let first = expected(&fixtures("recorded"))
            .iter()
            .map(|p| p.date)
            .min()
            .unwrap();
        let months = (today().year() - first.year()) * 12 + today().month() as i32
            - first.month() as i32
            + 1;
        assert_eq!(r["months"]["checked"], months);
        // Nothing vanished, nothing outside the window, no one-sided transfer in the fixture.
        assert_eq!(r["gone_at_source"], 0);
        assert_eq!(r["not_fetched"], 0);
        assert_eq!(r["unpaired"], c["entries"]["unpaired"]);
        // Sign convention the comparison relies on: the source reports expenses positive.
        let sums: std::collections::BTreeMap<String, Vec<import_ext::source::CategorySum>> =
            read(&fixtures("recorded"), "category_sums.json");
        assert!(
            sums.values()
                .flatten()
                .filter_map(|s| s.expenses.as_ref())
                .all(|e| exact(&e.sum).unwrap().is_sign_positive())
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn report_flags_a_wrong_balance(pool: PgPool) {
        let dir = scratch("recorded");
        let mut accs: Vec<Value> = read(&dir, "accounts.json");
        accs[0]["balance"] = json!(-11211.79);
        std::fs::write(
            dir.join("accounts.json"),
            serde_json::to_vec(&accs).unwrap(),
        )
        .unwrap();
        let (st, u, _) = setup_dir(pool, "a@x.io", &dir).await;
        let (status, _, _) = go(&st, u, vec![]).await;
        assert_eq!(status, "done");
        let r = last_report(&st, u).await;
        assert_eq!(r["ok"], false);
        let bad: Vec<&Value> = r["balances"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|b| b["ok"] == false)
            .collect();
        assert_eq!(bad.len(), 1, "{r}");
        assert_eq!(
            bad[0]["currency"], "USD",
            "balances carry the account's own currency"
        );
        assert_eq!(bad[0]["source"], "-11211.79");
        assert_eq!(bad[0]["local"], "-11211.80");
        // The exact difference is shown, not rounded away.
        assert_eq!(bad[0]["diff"], "-0.01");
        assert_eq!(r["months"]["mismatches"], json!([]));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn report_sums_merged_categories(pool: PgPool) {
        let (st, u, _) = setup(pool, "a@x.io").await;
        go(&st, u, vec![m("12", "13")]).await;
        let r = last_report(&st, u).await;
        assert_eq!(r["months"]["mismatches"], json!([]), "{r}");
        assert_eq!(r["ok"], true);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn report_counts_gone_and_unfetched_entries(pool: PgPool) {
        let dir = scratch("recorded");
        let (st, u, _) = setup_dir(pool, "a@x.io", &dir).await;
        go(&st, u, vec![]).await;
        // Source-side delete: stays local, reported.
        let mut es: Vec<Value> = read(&dir, "entries.json");
        let gone = es.pop().unwrap();
        std::fs::write(dir.join("entries.json"), serde_json::to_vec(&es).unwrap()).unwrap();
        let (_, _, c) = go(&st, u, vec![]).await;
        assert_eq!(c["entries"]["gone_at_source"], 1);
        let r = last_report(&st, u).await;
        assert_eq!(r["gone_at_source"], 1);
        // Its account's source tally still counts it: reported as not fetched too.
        assert_eq!(r["not_fetched"], 1, "{gone}");
        assert_eq!(r["ok"], false);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn report_cannot_false_pass(pool: PgPool) {
        let dir = scratch("recorded");
        let (st, u, _) = setup_dir(pool, "a@x.io", &dir).await;
        let (_, _, _) = go(&st, u, vec![]).await;
        let r = last_report(&st, u).await;
        assert_eq!(r["ok"], true);
        assert_eq!(r["months"]["mismatches_total"], 0);

        // A locally deleted imported entry is an unexplained difference against the source count.
        let mut tx = as_user(&st.pool, u).await.unwrap();
        let gone = mapped(&mut tx, "entry", "1").await.unwrap().unwrap();
        let acc = sqlx::query_scalar!("SELECT account_id FROM entry WHERE id = $1", gone)
            .fetch_one(&mut *tx)
            .await
            .unwrap();
        sqlx::query!("DELETE FROM entry WHERE id = $1", gone)
            .execute(&mut *tx)
            .await
            .unwrap();
        // ... and a locally added one shows as `local_added`.
        sqlx::query!(
            "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, created_by)
             VALUES ($1, 'expense', -1, 'CRC', now() - interval '1 day', $2)",
            acc,
            u
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        go(&st, u, vec![]).await;
        let r = last_report(&st, u).await;
        assert_eq!(r["ok"], false);
        let row = r["entry_counts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["account_id"] == json!(acc))
            .unwrap();
        // The rerun brought `skipped_deleted`, so the row stays short by one.
        assert_eq!(
            (row["unexplained"].as_i64(), row["local_added"].as_i64()),
            (Some(1), Some(1))
        );
        assert_eq!(row["ok"], false);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn report_fails_on_missing_balance_and_unknown_account(pool: PgPool) {
        let dir = scratch("recorded");
        let mut accs: Vec<Value> = read(&dir, "accounts.json");
        accs[1]["balance"] = Value::Null;
        std::fs::write(
            dir.join("accounts.json"),
            serde_json::to_vec(&accs).unwrap(),
        )
        .unwrap();
        let (st, u, _) = setup_dir(pool, "a@x.io", &dir).await;
        go(&st, u, vec![]).await;
        let r = last_report(&st, u).await;
        assert_eq!(r["balances"].as_array().unwrap().len(), 25);
        assert_eq!(r["balances"][1]["reason"], "no_source_balance");
        assert_eq!(r["ok"], false);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn report_fails_on_unknown_account_entry(pool: PgPool) {
        let dir = scratch("recorded");
        edit_entries(&dir, |es| es[0]["account"] = json!("999"));
        let (st, u, _) = setup_dir(pool, "a@x.io", &dir).await;
        go(&st, u, vec![]).await;
        let r = last_report(&st, u).await;
        assert_eq!(r["ok"], false);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn report_explains_planner_skips(pool: PgPool) {
        let dir = scratch("synthetic");
        // The synthetic source lists no tallies: give it the true ones (template included).
        let mut accs: Vec<Value> = read(&dir, "accounts.json");
        for (a, n) in accs.iter_mut().zip([6, 1, 0]) {
            a["count"] = json!(n);
        }
        std::fs::write(
            dir.join("accounts.json"),
            serde_json::to_vec(&accs).unwrap(),
        )
        .unwrap();
        let (st, u, _) = setup_dir(pool, "a@x.io", &dir).await;
        go(&st, u, vec![]).await;
        let r = last_report(&st, u).await;
        let rows = r["entry_counts"].as_array().unwrap();
        assert!(rows.iter().any(|c| c["skipped"].is_object()), "{r}");
        assert!(rows.iter().all(|c| c["unexplained"] == 0), "{r}");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn report_fails_on_lost_entries(pool: PgPool) {
        for (field, bad) in [("amount", json!("abc")), ("date", json!("not-a-date"))] {
            let dir = scratch("recorded");
            edit_entries(&dir, |es| es[0][field] = bad.clone());
            let (st, u, _) = setup_dir(pool.clone(), &format!("{field}@x.io"), &dir).await;
            let (status, _, _) = go(&st, u, vec![]).await;
            assert_eq!(status, "done");
            let r = last_report(&st, u).await;
            assert_eq!(r["ok"], false, "{field}");
            assert!(
                r["entry_counts"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|c| c["unexplained"] == 1),
                "{field}: {r}"
            );
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn report_caps_mismatches_but_counts_all(pool: PgPool) {
        let dir = scratch("recorded");
        let mut sums: Value = read(&dir, "category_sums.json");
        let rows = sums["2026-09"].as_array_mut().unwrap();
        for i in 0..250 {
            rows.push(json!({"category": format!("x{i}"), "expenses": {"sum": 5, "count": 1}, "incomes": null}));
        }
        std::fs::write(
            dir.join("category_sums.json"),
            serde_json::to_vec(&sums).unwrap(),
        )
        .unwrap();
        let (st, u, _) = setup_dir(pool, "a@x.io", &dir).await;
        go(&st, u, vec![]).await;
        let r = last_report(&st, u).await;
        assert_eq!(r["ok"], false);
        assert_eq!(r["months"]["mismatches_total"], 250);
        assert_eq!(r["months"]["mismatches"].as_array().unwrap().len(), 200);
    }

    /// The live source reports reconciliation cells as 0 although their entries are not: the
    /// report must not compare them.
    #[sqlx::test(migrations = "../../migrations")]
    async fn report_ignores_reconciliation_cells(pool: PgPool) {
        let dir = scratch("recorded");
        let mut sums: Value = read(&dir, "category_sums.json");
        let mut zeroed = 0;
        for rows in sums.as_object_mut().unwrap().values_mut() {
            for r in rows.as_array_mut().unwrap() {
                if r["category"] == "reconciliation" {
                    r["expenses"] = json!({"sum": 0.0, "count": 8});
                    r["incomes"] = json!({"sum": 0.0, "count": 15});
                    zeroed += 1;
                }
            }
        }
        assert!(zeroed > 0);
        std::fs::write(
            dir.join("category_sums.json"),
            serde_json::to_vec(&sums).unwrap(),
        )
        .unwrap();
        let (st, u, _) = setup_dir(pool, "a@x.io", &dir).await;
        go(&st, u, vec![]).await;
        let r = last_report(&st, u).await;
        assert_eq!(r["months"]["mismatches"], json!([]), "{r}");
        assert_eq!(r["ok"], true);
    }

    /// The source sums entries each rounded to cents: three 0.005 entries make 0.03, not 0.02.
    #[sqlx::test(migrations = "../../migrations")]
    async fn report_rounds_each_converted_entry(pool: PgPool) {
        let dir = scratch("recorded");
        edit_entries(&dir, |es| {
            for i in 0..3 {
                let mut e = es.iter().find(|e| e["id"] == "24").unwrap().clone();
                e["id"] = json!(format!("9000{i}"));
                e["amount"] = json!(-0.0025);
                e["category"] = json!("13");
                e["date"] = json!("2026-10-05");
                e["desc"] = json!(format!("rounding {i}"));
                e["currency"]["main_rate"] = json!(0.5);
                es.push(e);
            }
        });
        let mut accs: Vec<Value> = read(&dir, "accounts.json");
        accs[0]["balance"] = json!(-11211.8075);
        accs[0]["count"] = json!(accs[0]["count"].as_i64().unwrap() + 3);
        std::fs::write(
            dir.join("accounts.json"),
            serde_json::to_vec(&accs).unwrap(),
        )
        .unwrap();
        let mut sums: Value = read(&dir, "category_sums.json");
        sums["2026-10"].as_array_mut().unwrap().push(
            json!({"category": "13", "expenses": {"sum": 0.03, "count": 3}, "incomes": null}),
        );
        std::fs::write(
            dir.join("category_sums.json"),
            serde_json::to_vec(&sums).unwrap(),
        )
        .unwrap();
        let (st, u, _) = setup_dir(pool, "a@x.io", &dir).await;
        go(&st, u, vec![]).await;
        let r = last_report(&st, u).await;
        assert_eq!(r["months"]["mismatches"], json!([]), "{r}");
        assert_eq!(r["ok"], true, "{r}");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn importer_only_sends_get(pool: PgPool) {
        use crate::importer::mock::Script;
        let (st, u, seen) = setup(pool, "a@x.io").await;
        // Preview's source calls, then a run that fails on the 3rd entries request and retries.
        let src = Source::for_user(&st, u).await.unwrap();
        let _: Vec<Value> = src.get_all("/accounts").await.unwrap();
        let _: Vec<Value> = src.get_all("/categories").await.unwrap();
        let _: Vec<Value> = src.get_all("/tags").await.unwrap();
        {
            let mut q = seen.script.lock().unwrap();
            q.extend((0..6).map(|_| Script::Pass));
            q.push_back(Script::Status(500, None));
        }
        let (status, _, _) = go(&st, u, vec![]).await;
        assert_eq!(status, "failed");
        let (status, _, _) = go(&st, u, vec![]).await;
        assert_eq!(status, "done");
        let log = seen.log.lock().unwrap();
        assert!(log.len() > 10);
        for (method, pq, _) in log.iter() {
            let path = pq.split('?').next().unwrap();
            assert_eq!(method, "GET", "{pq}");
            assert!(
                [
                    "/me",
                    "/accounts",
                    "/categories",
                    "/tags",
                    "/entries",
                    "/budgets",
                    "/categories/sums"
                ]
                .contains(&path),
                "{pq}"
            );
        }
        assert!(
            log.iter()
                .any(|(_, pq, _)| pq.starts_with("/categories/sums"))
        );
    }

    struct Buf(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
    impl std::io::Write for Buf {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn no_amounts_in_logs(pool: PgPool) {
        let buf = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
        let w = buf.clone();
        let _g = tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_max_level(tracing::Level::TRACE)
                .with_writer(move || Buf(w.clone()))
                .finish(),
        );
        let (st, u, _) = setup(pool, "a@x.io").await;
        let (status, _, _) = go(&st, u, vec![]).await;
        assert_eq!(status, "done");
        let logs = String::from_utf8(buf.lock().unwrap().clone()).unwrap();
        // Positive control: our own lines are captured.
        assert!(logs.contains("import report built"), "capture is live");
        let dir = fixtures("recorded");
        let mut secrets: Vec<String> = vec!["tok-canary-77".into(), "Account ".into()];
        let accs: Vec<Value> = read(&dir, "accounts.json");
        secrets.extend(
            accs.iter()
                .filter_map(|a| a["balance"].as_f64())
                .map(|b| b.to_string())
                .filter(|b| b.len() >= 7),
        );
        let es: Vec<Value> = read(&dir, "entries.json");
        secrets.extend(
            es.iter()
                .filter_map(|e| e["desc"].as_str())
                .filter(|d| d.len() > 5)
                .take(30)
                .map(String::from),
        );
        for needle in secrets {
            assert!(!logs.contains(&needle), "log leaks {needle}");
        }
    }

    async fn budget_world(pool: PgPool) -> (AppState, Uuid) {
        let (st, u, _) = setup_dir(pool, "a@x.io", &fixtures("synthetic_budgets")).await;
        (st, u)
    }

    fn skipped_items(rep: &Value) -> Vec<(String, String)> {
        let mut v: Vec<_> = rep["skipped_items"]
            .as_array()
            .expect("report lists skipped items")
            .iter()
            .map(|i| {
                (
                    i["source_id"].as_str().unwrap().to_owned(),
                    i["reason"].as_str().unwrap().to_owned(),
                )
            })
            .collect();
        v.sort();
        v
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn import_budgets_and_rules(pool: PgPool) {
        let (st, u) = budget_world(pool).await;
        let (status, err, c) = go(&st, u, vec![]).await;
        assert_eq!((status.as_str(), err), ("done", None));
        assert_eq!(c["budgets"]["created"], 2);
        assert_eq!(c["rules"]["created"], 2);
        let mut tx = as_user(&st.pool, u).await.unwrap();
        let b = sqlx::query!(
            "SELECT b.name, b.carry, b.start_month, b.account_ids, l.amount, l.carry AS lcarry, l.category_id AS lcat,
                    b.category_id, l.from_month
             FROM budget b JOIN budget_limit l ON l.budget_id = b.id ORDER BY b.name"
        )
        .fetch_all(&mut *tx)
        .await
        .unwrap();
        assert_eq!(b.len(), 2);
        let ym = |y, m| NaiveDate::from_ymd_opt(y, m, 1).unwrap();
        assert_eq!(b[0].name, "Eating out");
        assert_eq!(b[0].amount, "5000.5".parse::<Decimal>().unwrap());
        assert_eq!(
            (b[0].carry, b[0].start_month, b[0].from_month),
            (false, ym(2026, 3), ym(2026, 3))
        );
        assert_eq!(
            b[0].account_ids,
            Some(vec![local_of(&st, u, "account", "1").await])
        );
        assert_eq!(b[1].name, "Groceries");
        assert_eq!(b[1].amount, Decimal::from(200_000));
        assert_eq!(
            (b[1].carry, b[1].lcarry, b[1].start_month),
            (true, true, ym(2025, 11))
        );
        assert_eq!(
            (b[1].account_ids.clone(), b[1].lcat),
            (None, b[1].category_id)
        );
        assert_eq!(b[1].category_id, local_of(&st, u, "category", "1").await);
        let r = sqlx::query!(
            "SELECT kind, amount, freq, interval, anchor, done_through, description, category_id
             FROM recurrence_rule ORDER BY anchor"
        )
        .fetch_all(&mut *tx)
        .await
        .unwrap();
        assert_eq!(r.len(), 2);
        assert_eq!(
            (
                r[0].kind.as_str(),
                r[0].amount,
                r[0].freq.as_str(),
                r[0].interval
            ),
            ("expense", Decimal::from(50_000), "monthly", 1)
        );
        assert_eq!(r[0].anchor, NaiveDate::from_ymd_opt(2026, 1, 5).unwrap());
        assert_eq!(r[0].description, "Rent");
        assert_eq!(
            r[0].category_id,
            Some(local_of(&st, u, "category", "1").await)
        );
        assert_eq!(
            (
                r[1].kind.as_str(),
                r[1].amount,
                r[1].freq.as_str(),
                r[1].interval
            ),
            ("income", Decimal::from(100), "weekly", 2)
        );
        // The job must not backfill what the entry import already brought.
        assert!(r.iter().all(|r| r.done_through == Some(today())));
        // And no occurrence entries were made by the import.
        assert_eq!(
            count(
                &st,
                u,
                "SELECT count(*) FROM entry WHERE rule_id IS NOT NULL"
            )
            .await,
            0
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn rerun_zero_changes(pool: PgPool) {
        let (st, u) = budget_world(pool).await;
        go(&st, u, vec![]).await;
        let (_, _, c) = go(&st, u, vec![]).await;
        for k in ["budgets", "rules"] {
            assert_eq!(
                (c[k]["created"].as_i64(), c[k]["updated"].as_i64()),
                (Some(0), Some(0)),
                "{k}"
            );
            assert_eq!(c[k]["unchanged"], 2, "{k}");
        }
        assert_eq!(count(&st, u, "SELECT count(*) FROM budget").await, 2);
        assert_eq!(count(&st, u, "SELECT count(*) FROM budget_limit").await, 2);
        assert_eq!(
            count(&st, u, "SELECT count(*) FROM recurrence_rule").await,
            2
        );
        // Local edits and deletes survive a rerun.
        {
            let mut tx = as_user(&st.pool, u).await.unwrap();
            sqlx::query!("DELETE FROM budget WHERE name = 'Groceries'")
                .execute(&mut *tx)
                .await
                .unwrap();
            tx.commit().await.unwrap();
        }
        go(&st, u, vec![]).await;
        assert_eq!(count(&st, u, "SELECT count(*) FROM budget").await, 1);
        // A local rename and a deleted rule also survive.
        {
            let mut tx = as_user(&st.pool, u).await.unwrap();
            sqlx::query!("UPDATE budget SET name = 'Mine'")
                .execute(&mut *tx)
                .await
                .unwrap();
            sqlx::query!("DELETE FROM recurrence_rule WHERE description = 'Rent'")
                .execute(&mut *tx)
                .await
                .unwrap();
            tx.commit().await.unwrap();
        }
        go(&st, u, vec![]).await;
        assert_eq!(
            count(&st, u, "SELECT count(*) FROM budget WHERE name = 'Mine'").await,
            1
        );
        assert_eq!(
            count(&st, u, "SELECT count(*) FROM recurrence_rule").await,
            1
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn budgets_refused_keeps_the_ledger_import(pool: PgPool) {
        for code in ["404", "403"] {
            let dir = scratch("synthetic_budgets");
            std::fs::write(dir.join("budgets.status"), code).unwrap();
            let (st, u, _) = setup_dir(pool.clone(), &format!("b{code}@x.io"), &dir).await;
            let (status, err, c) = go(&st, u, vec![]).await;
            assert_eq!((status.as_str(), err), ("done", None), "{code}");
            assert_eq!(
                (
                    c["budgets"]["created"].as_i64(),
                    c["rules"]["created"].as_i64()
                ),
                (Some(0), Some(2))
            );
            assert_eq!(last_report(&st, u).await["budgets_unavailable"], true);
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn unsupported_listed(pool: PgPool) {
        let (st, u) = budget_world(pool).await;
        let (_, _, c) = go(&st, u, vec![]).await;
        assert_eq!(
            (
                c["budgets"]["skipped"].as_i64(),
                c["rules"]["skipped"].as_i64()
            ),
            (Some(8), Some(3))
        );
        let want: Vec<(String, String)> = [
            ("12", "unsupported_type"),
            ("13", "not_monthly"),
            ("14", "tag_based"),
            ("15", "multi_category"),
            ("16", "bad_name"),
            ("17", "no_category"),
            ("18", "bad_limit"),
            ("19", "bad_name"),
            ("22-0T", "unsupported_frequency"),
            ("23-0T", "transfer"),
            ("25-0T", "limited_count"),
        ]
        .iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect();
        assert_eq!(skipped_items(&last_report(&st, u).await), want);
    }
}
