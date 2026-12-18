//! What creates notifications. Every trigger is idempotent through the dedup key, so a tick
//! that crashes half way is simply run again.

use super::{Fanout, Kind, New, create, create_for};
use crate::{
    AppState,
    db::as_user,
    error::AppError,
    money,
    recurrence::{Freq, occurrences},
    routes::budgets,
    state,
};
use rust_decimal::Decimal;
use time::{Date, OffsetDateTime};
use uuid::Uuid;

pub struct TickUser {
    pub id: Uuid,
    pub timezone: String,
    pub language: String,
    pub monthly_report: bool,
    pub month_start_day: i16,
}

pub async fn run(st: &AppState, u: &TickUser, now: OffsetDateTime) -> Result<(), AppError> {
    reminders(st, u).await?;
    recurring(st, u, now).await?;
    limits(st, u).await?;
    monthly(st, u, now).await?;
    budget_thresholds(st, u, now).await?;
    due_entries(st, u).await?;
    Ok(())
}

/// The user's entries that were future-dated when made (planned, installment cuotas) and whose time has now come:
/// each gets its entry alert once (the per-recipient dedup key stops a second one, also after the creation-time
/// alert). Entries created after their own date (bank import, recurring job, legacy import) are not planned ones.
/// A transfer is announced from its outgoing leg only. Looks two days back, so a short downtime loses nothing.
pub async fn due_entries(st: &AppState, u: &TickUser) -> Result<usize, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    let ids = sqlx::query_scalar!(
        "SELECT e.id FROM entry e JOIN account a ON a.id = e.account_id
         WHERE a.owner_id = pw_uid() AND e.occurred_at <= now() AND e.occurred_at > now() - interval '2 days'
           AND e.created_at < e.occurred_at AND e.split_parent_id IS NULL
           AND (e.kind <> 'transfer' OR e.amount < 0) AND e.kind <> 'adjustment'
           AND NOT EXISTS (SELECT 1 FROM notification n WHERE n.dedup_key = 'entry_created:' || e.id)"
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    for id in &ids {
        super::entry::announce(st, u.id, *id, None).await;
    }
    Ok(ids.len())
}

/// shortcut: a creator downgraded to viewer fails `entry_update` RLS, so the row is skipped and stays
/// pending forever (silent, no leak); clear remind_at on downgrade if anyone asks.
/// Fires the user's due reminders once each (`reminded_at` is set in the same transaction).
pub async fn reminders(st: &AppState, u: &TickUser) -> Result<usize, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    let due = sqlx::query!(
        r#"UPDATE entry SET reminded_at = now()
           WHERE created_by = pw_uid() AND remind_at <= now() AND reminded_at IS NULL
           RETURNING id, remind_at AS "remind_at!",
                     (SELECT c.name FROM category c WHERE c.id = entry.category_id) AS "category?""#
    )
    .fetch_all(&mut *tx)
    .await?;
    let n = due.len();
    for d in due {
        create(
            &mut tx,
            New {
                kind: Kind::Reminder,
                name: d.category.as_deref().unwrap_or(""),
                ref_kind: Some("entry"),
                ref_id: Some(d.id),
                dedup_key: format!(
                    "reminder:{}:{}",
                    d.id,
                    crate::dates::rfc3339_secs(d.remind_at)
                ),
            },
            Fanout::All,
        )
        .await?;
    }
    tx.commit().await?;
    Ok(n)
}

/// Creates every occurrence of the user's own rules that is due (local date up to today, never
/// before the rule existed) and not there yet, so a restart or downtime catches up once.
/// Editors' rules are left to the owner's tick: the tags and category are the owner's to read.
/// A rule that fails is logged and skipped, the others still run. Returns the entries created.
pub async fn recurring(
    st: &AppState,
    u: &TickUser,
    now: OffsetDateTime,
) -> Result<usize, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    let ids = sqlx::query_scalar!(
        "SELECT r.id FROM recurrence_rule r JOIN account a ON a.id = r.account_id
         WHERE a.owner_id = pw_uid() ORDER BY r.id"
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    let mut made = 0;
    for id in ids {
        match occurrences_for(st, u, id, now).await {
            Ok(n) => made += n,
            Err(e) => {
                tracing::warn!(user = %u.id, rule = %id, error = ?e, "recurring rule skipped")
            }
        }
    }
    Ok(made)
}

async fn occurrences_for(
    st: &AppState,
    u: &TickUser,
    rule: Uuid,
    now: OffsetDateTime,
) -> Result<usize, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    let Some(r) = sqlx::query!(
        r#"SELECT description, freq, interval, anchor, end_date, created_at, done_through,
                  (SELECT c.name FROM category c WHERE c.id = category_id) AS "category?"
           FROM recurrence_rule WHERE id = $1"#,
        rule
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(0);
    };
    let freq = Freq::parse(&r.freq).ok_or(AppError::Internal)?;
    let today = state::local_date(now, &u.timezone);
    let mut from = r.anchor.max(state::local_date(r.created_at, &u.timezone));
    if let Some(done) = r.done_through {
        from = from.max(done + time::Duration::days(1));
    }
    if from > today {
        return Ok(0);
    }
    let due = occurrences(freq, r.interval as u32, r.anchor, r.end_date, from, today);
    // Someone who gets an alert per transaction already hears about this occurrence, with its amount.
    let alerted = sqlx::query_scalar!("SELECT notify_entries FROM app_user WHERE id = pw_uid()")
        .fetch_one(&mut *tx)
        .await?;
    let mut made = 0;
    let mut created = Vec::new();
    for day in due {
        let Some(id) = make_occurrence(&mut tx, rule, day, &u.timezone).await? else {
            continue;
        };
        let name = r
            .category
            .as_deref()
            .filter(|c| !c.is_empty())
            .unwrap_or(&r.description);
        if !alerted {
            create(
                &mut tx,
                New {
                    kind: Kind::RecurringCreated,
                    name,
                    ref_kind: Some("entry"),
                    ref_id: Some(id),
                    dedup_key: format!("rule:{rule}:{day}"),
                },
                Fanout::All,
            )
            .await?;
        }
        made += 1;
        created.push(id);
    }
    sqlx::query!(
        "UPDATE recurrence_rule SET done_through = $2 WHERE id = $1",
        rule,
        today
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    for id in created {
        super::entry::announce(st, u.id, id, None).await;
    }
    Ok(made)
}

/// Makes the occurrence of `rule` on `day` the way the job does: local midnight, the rule's amount (a variable rule's
/// newest occurrence amount), category and tags. None when it is already there. Tags the caller cannot read (deleted
/// ones, or the owner's when an editor calls) are left out, as they would fail the insert.
pub(crate) async fn make_occurrence(
    tx: &mut sqlx::PgConnection,
    rule: Uuid,
    day: Date,
    tz: &str,
) -> Result<Option<Uuid>, AppError> {
    let Some(at) = state::local_midnight(day, tz) else {
        return Ok(None);
    };
    let r = sqlx::query!(
        r#"SELECT account_id, kind, to_account_id, amount, currency, category_id, description, variable,
                  ARRAY(SELECT t.id FROM tag t WHERE t.id = ANY(tag_ids) AND t.owner_id = pw_uid()) AS "tags!"
           FROM recurrence_rule WHERE id = $1"#,
        rule
    )
    .fetch_one(&mut *tx)
    .await?;
    if let Some(to) = r.to_account_id {
        return transfer_occurrence(
            tx,
            rule,
            day,
            at,
            (r.account_id, &r.currency, r.amount),
            to,
            &r.description,
        )
        .await;
    }
    let kind = crate::routes::entries::entry_kind(&r.kind).ok_or(AppError::Internal)?;
    let amount = if r.variable {
        sqlx::query_scalar!(
            "SELECT amount FROM entry WHERE rule_id = $1 ORDER BY occurrence_date DESC LIMIT 1",
            rule
        )
        .fetch_optional(&mut *tx)
        .await?
    } else {
        None
    }
    .unwrap_or(money::signed(kind, r.amount));
    let id = sqlx::query_scalar!(
        "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, time_known,
                            description, category_id, created_by, rule_id, occurrence_date, review_state)
         VALUES ($1, $2, $3, $4, $5, false, $6, $7, pw_uid(), $8, $9,
                 CASE WHEN $10 THEN 'unreviewed' ELSE 'none' END)
         ON CONFLICT (rule_id, occurrence_date) DO NOTHING RETURNING id",
        r.account_id,
        r.kind,
        amount,
        r.currency,
        at,
        r.description,
        r.category_id,
        rule,
        day,
        r.variable
    )
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(id) = id {
        sqlx::query!(
            "INSERT INTO entry_tag (entry_id, tag_id) SELECT $1, unnest($2::uuid[])",
            id,
            &r.tags
        )
        .execute(&mut *tx)
        .await?;
    }
    Ok(id)
}

/// A transfer rule's occurrence: both legs through the same `insert_pair` as POST /transfers, the outgoing one
/// carrying (rule, day), so a second run finds it and writes nothing. The received amount of a cross-currency rule
/// is the fixed sent amount converted at the rate of `day`; the outgoing leg is left `unreviewed` so the user confirms
/// it (and can correct the received amount); with no rate it fails (the rule is retried on the next tick instead of skipping the date).
async fn transfer_occurrence(
    tx: &mut sqlx::PgConnection,
    rule: Uuid,
    day: Date,
    at: OffsetDateTime,
    from: (Uuid, &str, Decimal),
    to: Uuid,
    description: &str,
) -> Result<Option<Uuid>, AppError> {
    // An admin account transfer can leave the two accounts with different owners: the rule can no longer run.
    let same_owner = sqlx::query_scalar!(
        r#"SELECT COALESCE((SELECT owner_id FROM account WHERE id = $1) = (SELECT owner_id FROM account WHERE id = $2), false) AS "same!""#,
        from.0,
        to
    )
    .fetch_one(&mut *tx)
    .await?;
    if !same_owner {
        tracing::warn!(rule = %rule, "transfer rule spans two owners, occurrence skipped");
        return Ok(None);
    }
    let to_currency = sqlx::query_scalar!("SELECT currency FROM account WHERE id = $1", to)
        .fetch_one(&mut *tx)
        .await?;
    let cross = to_currency != from.1;
    let received = if cross {
        let base = if from.1 == "CRC" {
            &to_currency
        } else {
            from.1
        };
        let rates = crate::sharing::load_rates_for(
            &mut *tx,
            crate::sharing::cr_date(at),
            crate::sharing::cr_date(at),
            &[base],
        )
        .await?;
        money::convert(
            from.2,
            from.1,
            &to_currency,
            None,
            crate::sharing::rate_on(&rates, from.1, &to_currency, at),
        )
        .ok_or(AppError::Validation("fx_rate_missing"))?
    } else {
        from.2
    };
    let by = sqlx::query_scalar!("SELECT pw_uid()")
        .fetch_one(&mut *tx)
        .await?
        .ok_or(AppError::Internal)?;
    let pair = crate::routes::transfers::insert_pair(
        tx,
        &crate::routes::transfers::NewPair {
            from: (from.0, from.1, from.2),
            to: (to, &to_currency, received),
            at,
            time_known: false,
            description,
            key: None,
            source: None,
            by,
            rule: Some((rule, day)),
            // asks for confirmation every time: same currency just to check, cross-currency to fix the amount
            review_state: "unreviewed",
        },
    )
    .await?;
    Ok(pair.map(|p| p.0))
}

/// Notices when this financial period's spending of a budget reaches 80 % and 100 % of what is available:
/// each fires once per budget and month (dedup key), also if spending later drops and rises again.
/// Only the current month, so a backdated entry into a closed month stays silent.
// shortcut: reloads history from the budget's start month each tick; cache per-month spent if ticks get slow.
pub async fn budget_thresholds(
    st: &AppState,
    u: &TickUser,
    now: OffsetDateTime,
) -> Result<usize, AppError> {
    let month = crate::period::label_of(
        state::local_date(now, &u.timezone),
        u.month_start_day as u32,
    );
    let mut tx = as_user(&st.pool, u.id).await?;
    let bs = budgets::load(&mut tx, None).await?;
    let comp = budgets::compute(
        &mut tx,
        &u.timezone,
        u.month_start_day as u32,
        now,
        &bs,
        month..=month,
        false,
        false,
    )
    .await?;
    let mut made = 0;
    for (b, c) in bs.iter().zip(comp) {
        let Some(s) = c.states.last() else { continue };
        for (pct, kind) in [(80, Kind::Budget80), (100, Kind::Budget100)] {
            if !s.reached(pct) {
                continue;
            }
            let n = New {
                kind,
                name: &b.name,
                ref_kind: None,
                ref_id: None,
                dedup_key: format!("budget:{}:{}:{pct}", b.id, crate::dates::fmt_ym(month)),
            };
            made += usize::from(create(&mut tx, n, Fanout::All).await?.is_some());
        }
    }
    tx.commit().await?;
    Ok(made)
}

/// One notice per crossing below `balance_limit` (strictly below) for the owner and everyone
/// the account is shared with; `limit_below` / `limit_epoch` hold the crossing state.
/// Returns how many accounts crossed.
// shortcut: evaluated per tick (≤ 60 s after the write, any write path incl. import); a dip shorter than one tick is missed; move to write-time if that matters.
pub async fn limits(st: &AppState, u: &TickUser) -> Result<usize, AppError> {
    let mut tx = as_user(&st.pool, u.id).await?;
    let accs = sqlx::query!(
        r#"SELECT id, name, limit_below, limit_epoch,
                  COALESCE(pw_account_balance(id) < balance_limit, false) AS "below!"
           FROM account
           WHERE owner_id = pw_uid() AND NOT archived AND (balance_limit IS NOT NULL OR limit_below)"#
    )
    .fetch_all(&mut *tx)
    .await?;
    let mut crossed = 0;
    for a in accs {
        if a.below && !a.limit_below {
            let sharees = sqlx::query_scalar!(
                "SELECT user_id FROM account_share WHERE account_id = $1",
                a.id
            )
            .fetch_all(&mut *tx)
            .await?;
            // Sharees first, the owner's flag commits last: a crash in between retries, and
            // the dedup key keeps the notices single.
            for r in sharees {
                create_for(
                    st,
                    r,
                    limit_notice(&a.name, a.id, a.limit_epoch),
                    Fanout::All,
                )
                .await?;
            }
            create(
                &mut tx,
                limit_notice(&a.name, a.id, a.limit_epoch),
                Fanout::All,
            )
            .await?;
            sqlx::query!("UPDATE account SET limit_below = true WHERE id = $1", a.id)
                .execute(&mut *tx)
                .await?;
            crossed += 1;
        } else if !a.below && a.limit_below {
            sqlx::query!(
                "UPDATE account SET limit_below = false, limit_epoch = limit_epoch + 1 WHERE id = $1",
                a.id
            )
            .execute(&mut *tx)
            .await?;
        }
    }
    tx.commit().await?;
    Ok(crossed)
}

fn limit_notice(name: &str, acc: Uuid, epoch: i32) -> New<'_> {
    New {
        kind: Kind::AccountBelowLimit,
        name,
        ref_kind: Some("account"),
        ref_id: Some(acc),
        dedup_key: format!("limit:{acc}:{epoch}"),
    }
}

/// `Some("YYYY-MM")` of the financial period that just closed (named by its start month), from
/// 07:00 on the local day the next one starts, `start_day`.
pub fn report_due(now: OffsetDateTime, tz: &str, start_day: i16) -> Option<String> {
    let l = crate::tz::local_datetime(now, &crate::tz::Tz::parse(tz));
    if u32::from(l.day()) != start_day as u32 || l.hour() < 7 {
        return None;
    }
    let (y, m) = if l.month() == time::Month::January {
        (l.year() - 1, 12)
    } else {
        (l.year(), l.month() as u32 - 1)
    };
    Some(format!("{y}-{m:02}"))
}

/// The monthly report notice: always in-app, by email only when the user opted in.
/// True when it was created now.
// shortcut: missed if the server is down all of the local start day; add a catch-up window if that matters.
pub async fn monthly(st: &AppState, u: &TickUser, now: OffsetDateTime) -> Result<bool, AppError> {
    let Some(month) = report_due(now, &u.timezone, u.month_start_day) else {
        return Ok(false);
    };
    let fanout = if u.monthly_report {
        Fanout::EmailOnly
    } else {
        Fanout::None
    };
    let id = create_for(
        st,
        u.id,
        New {
            kind: Kind::ReportReady,
            name: &month,
            ref_kind: Some("report"),
            ref_id: None,
            // The start day is part of the key (except the calendar month, whose key is unchanged), so
            // changing it never swallows the report of a differently bounded period of the same label.
            dedup_key: if u.month_start_day == 1 {
                format!("report:{month}")
            } else {
                format!("report:{month}:{}", u.month_start_day)
            },
        },
        fanout,
    )
    .await?;
    Ok(id.is_some())
}

/// Tells the owner a job is paused. Never fails the caller: a lost notice is only logged.
pub async fn job_paused(st: &AppState, owner: Uuid, job: &str, dedup_key: String) {
    let n = New {
        kind: Kind::JobPaused,
        name: job,
        ref_kind: None,
        ref_id: None,
        dedup_key,
    };
    if let Err(e) = create_for(st, owner, n, Fanout::All).await {
        tracing::warn!(user = %owner, error = ?e, "job_paused notice failed");
    }
}

/// One notice per active admin and day. Never fails the caller.
pub async fn fx_failing(st: &AppState, day: Date) {
    let admins =
        match sqlx::query_scalar!("SELECT id FROM app_user WHERE is_admin AND NOT disabled")
            .fetch_all(&st.pool)
            .await
        {
            Ok(a) => a,
            Err(e) => return drop(AppError::from(e)),
        };
    for a in admins {
        let n = New {
            kind: Kind::FxFailing,
            name: "",
            ref_kind: None,
            ref_id: None,
            dedup_key: format!("fx:{day}"),
        };
        if let Err(e) = create_for(st, a, n, Fanout::All).await {
            tracing::warn!(user = %a, error = ?e, "fx_failing notice failed");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        notify::message::render,
        testutil::{self, Auth, Fx, call_as, login},
    };
    use axum::http::{Method, StatusCode};
    use serde_json::{Value, json};
    use sqlx::PgPool;

    // Far enough ahead that these tests do not rot.
    const FUTURE: &str = "2036-11-20T18:00";

    async fn tick_user(pool: &PgPool, id: Uuid) -> TickUser {
        let r = sqlx::query!(
            "SELECT timezone, language, monthly_report, month_start_day FROM app_user WHERE id = $1",
            id
        )
        .fetch_one(pool)
        .await
        .unwrap();
        TickUser {
            id,
            timezone: r.timezone,
            language: r.language,
            monthly_report: r.monthly_report,
            month_start_day: r.month_start_day,
        }
    }

    async fn setup(pool: PgPool) -> (AppState, Fx) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        (st, fx)
    }

    async fn count(pool: &PgPool, user: Uuid, kind: &str) -> i64 {
        sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!" FROM notification WHERE owner_id = $1 AND kind = $2"#,
            user,
            kind
        )
        .fetch_one(pool)
        .await
        .unwrap()
    }

    async fn api(
        st: &AppState,
        who: &str,
        m: Method,
        uri: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        let app = crate::app(st.clone(), "/nonexistent");
        let a = Auth::Cookie(login(app.clone(), who, testutil::PW).await);
        call_as(app, m, uri, &a, Some(body)).await
    }

    fn new_entry(acc: Uuid, key: &str, extra: Value) -> Value {
        let mut b = json!({"account_id": acc, "kind": "expense", "amount": "10",
            "occurred_at": "2026-10-27T08:00", "idempotency_key": key});
        for (k, v) in extra.as_object().unwrap() {
            b[k] = v.clone();
        }
        b
    }

    async fn force_due(pool: &PgPool, entry: Uuid, ago_minutes: i32) {
        sqlx::query!(
            "UPDATE entry SET remind_at = now() - make_interval(mins => $2) WHERE id = $1",
            entry,
            ago_minutes
        )
        .execute(pool)
        .await
        .unwrap();
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn remind_in_past_refused(pool: PgPool) {
        let (st, fx) = setup(pool).await;
        let past = crate::dates::rfc3339(OffsetDateTime::now_utc() - time::Duration::minutes(1));
        let (s, b) = api(
            &st,
            "owner@x.io",
            Method::POST,
            "/api/entries",
            new_entry(fx.acc, "k", json!({"remind_at": past})),
        )
        .await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("remind_in_past"))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn remind_roundtrip_tz(pool: PgPool) {
        let (st, fx) = setup(pool.clone()).await;
        sqlx::query!(
            "UPDATE app_user SET timezone = 'America/New_York' WHERE id = $1",
            fx.owner
        )
        .execute(&pool)
        .await
        .unwrap();
        let (s, b) = api(
            &st,
            "owner@x.io",
            Method::POST,
            "/api/entries",
            new_entry(fx.acc, "k", json!({"remind_at": FUTURE})),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED, "{b}");
        assert_eq!(
            (b["remind_at"].as_str(), b["remind_local"].as_str()),
            (Some("20/11/36 18:00"), Some(FUTURE))
        );
        let id: Uuid = b["id"].as_str().unwrap().parse().unwrap();
        let at = sqlx::query_scalar!("SELECT remind_at FROM entry WHERE id = $1", id)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(crate::dates::rfc3339(at.unwrap()), "2036-11-20T23:00:00Z");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn past_entry_future_reminder_ok(pool: PgPool) {
        let (st, fx) = setup(pool).await;
        let tomorrow = crate::dates::rfc3339(OffsetDateTime::now_utc() + time::Duration::days(1));
        let (s, b) = api(
            &st,
            "owner@x.io",
            Method::POST,
            "/api/entries",
            new_entry(fx.acc, "k", json!({"remind_at": tomorrow})),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED, "{b}");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn reminder_fires_once(pool: PgPool) {
        let (st, fx) = setup(pool.clone()).await;
        sqlx::query!(
            "UPDATE category SET name = 'Electricidad' WHERE id = $1",
            fx.own_cat
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query!(
            "UPDATE app_user SET language = 'es' WHERE id = $1",
            fx.owner
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query!(
            "UPDATE entry SET remind_at = now() - interval '1 hour' WHERE id = $1",
            fx.entry
        )
        .execute(&pool)
        .await
        .unwrap();
        let u = tick_user(&pool, fx.owner).await;
        assert_eq!(reminders(&st, &u).await.unwrap(), 1);
        assert_eq!(reminders(&st, &u).await.unwrap(), 0);
        let n = sqlx::query!(
            "SELECT name FROM notification WHERE owner_id = $1",
            fx.owner
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(n.len(), 1);
        assert_eq!(
            render(Kind::Reminder, &n[0].name, &u.language),
            "Recordatorio: Electricidad"
        );
        let r = sqlx::query_scalar!("SELECT reminded_at FROM entry WHERE id = $1", fx.entry)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(r.is_some());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn edit_remind_resets(pool: PgPool) {
        let (st, fx) = setup(pool.clone()).await;
        let uri = format!("/api/entries/{}", fx.entry);
        let patch = |v: Value| {
            api(
                &st,
                "owner@x.io",
                Method::PATCH,
                &uri,
                json!({"remind_at": v}),
            )
        };
        let (s, b) = patch(json!(FUTURE)).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        force_due(&pool, fx.entry, 60).await;
        let u = tick_user(&pool, fx.owner).await;
        assert_eq!(reminders(&st, &u).await.unwrap(), 1);
        let (s, b) = patch(json!(FUTURE)).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        force_due(&pool, fx.entry, 30).await;
        assert_eq!(reminders(&st, &u).await.unwrap(), 1, "new time fires again");
        assert_eq!(count(&pool, fx.owner, "reminder").await, 2);
        // A form resending the reminder it already has (now past) is not an error.
        let cur = sqlx::query_scalar!("SELECT remind_at FROM entry WHERE id = $1", fx.entry)
            .fetch_one(&pool)
            .await
            .unwrap()
            .unwrap();
        let (s, b) = patch(json!(crate::dates::rfc3339(cur))).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        let (s, b) = patch(Value::Null).await;
        assert_eq!((s, b["remind_at"].is_null()), (StatusCode::OK, true), "{b}");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn reminder_goes_to_creator(pool: PgPool) {
        let (st, fx) = setup(pool.clone()).await;
        let (s, b) = api(
            &st,
            "editor@x.io",
            Method::POST,
            "/api/entries",
            new_entry(fx.acc, "k", json!({"remind_at": FUTURE})),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED, "{b}");
        let id: Uuid = b["id"].as_str().unwrap().parse().unwrap();
        force_due(&pool, id, 5).await;
        assert_eq!(
            reminders(&st, &tick_user(&pool, fx.owner).await)
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            reminders(&st, &tick_user(&pool, fx.editor).await)
                .await
                .unwrap(),
            1
        );
        assert_eq!(count(&pool, fx.editor, "reminder").await, 1);
        assert_eq!(count(&pool, fx.owner, "reminder").await, 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn only_creator_sets_reminder(pool: PgPool) {
        let (st, fx) = setup(pool.clone()).await;
        let uri = format!("/api/entries/{}", fx.entry); // created by the owner
        let (s, b) = api(
            &st,
            "editor@x.io",
            Method::PATCH,
            &uri,
            json!({"remind_at": FUTURE}),
        )
        .await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("remind_not_creator"))
        );
        let (s, b) = api(
            &st,
            "owner@x.io",
            Method::PATCH,
            &uri,
            json!({"remind_at": FUTURE}),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{b}");
        let (s, b) = api(
            &st,
            "editor@x.io",
            Method::PATCH,
            &uri,
            json!({"remind_at": null}),
        )
        .await;
        assert_eq!((s, b["remind_at"].is_null()), (StatusCode::OK, true), "{b}");
        let still = sqlx::query_scalar!("SELECT remind_at FROM entry WHERE id = $1", fx.entry)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(
            still.is_some(),
            "the null from a non-creator changed nothing"
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn reminder_uncategorised(pool: PgPool) {
        let (st, fx) = setup(pool.clone()).await;
        sqlx::query!(
            "UPDATE entry SET category_id = NULL WHERE id = $1",
            fx.entry
        )
        .execute(&pool)
        .await
        .unwrap();
        force_due(&pool, fx.entry, 5).await;
        let u = tick_user(&pool, fx.owner).await;
        assert_eq!(reminders(&st, &u).await.unwrap(), 1);
        let n = sqlx::query_scalar!(
            "SELECT name FROM notification WHERE owner_id = $1",
            fx.owner
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(render(Kind::Reminder, &n, "en"), "Reminder: No category");
    }

    async fn spend(pool: &PgPool, fx: &Fx, amount: i32) {
        sqlx::query!(
            "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, created_by)
             VALUES ($1, $2, $3, 'CRC', now(), $4)",
            fx.acc,
            if amount < 0 { "expense" } else { "income" },
            rust_decimal::Decimal::from(amount),
            fx.owner
        )
        .execute(pool)
        .await
        .unwrap();
    }

    async fn limit(pool: &PgPool, fx: &Fx) {
        sqlx::query!(
            "UPDATE account SET balance_limit = -1000 WHERE id = $1",
            fx.acc
        )
        .execute(pool)
        .await
        .unwrap();
    }

    async fn limit_counts(pool: &PgPool, fx: &Fx) -> (i64, i64) {
        (
            count(pool, fx.owner, "account_below_limit").await,
            count(pool, fx.viewer, "account_below_limit").await,
        )
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn limit_once_per_crossing(pool: PgPool) {
        let (st, fx) = setup(pool.clone()).await;
        limit(&pool, &fx).await;
        let u = tick_user(&pool, fx.owner).await;
        spend(&pool, &fx, -1500).await;
        assert_eq!(limits(&st, &u).await.unwrap(), 1);
        assert_eq!(limit_counts(&pool, &fx).await, (1, 1));
        spend(&pool, &fx, -10).await;
        assert_eq!(limits(&st, &u).await.unwrap(), 0);
        assert_eq!(limit_counts(&pool, &fx).await, (1, 1));
        spend(&pool, &fx, 10_000).await;
        assert_eq!(limits(&st, &u).await.unwrap(), 0);
        let epoch = sqlx::query_scalar!("SELECT limit_epoch FROM account WHERE id = $1", fx.acc)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(epoch, 1);
        spend(&pool, &fx, -10_000).await;
        assert_eq!(limits(&st, &u).await.unwrap(), 1);
        assert_eq!(limit_counts(&pool, &fx).await, (2, 2));
    }

    /// A purge must not swallow the next real alert (dedup key carries the epoch).
    #[sqlx::test(migrations = "../../migrations")]
    async fn limit_alerts_again_after_a_purge(pool: PgPool) {
        let (st, fx) = setup(pool.clone()).await;
        limit(&pool, &fx).await;
        let u = tick_user(&pool, fx.owner).await;
        spend(&pool, &fx, -1500).await;
        assert_eq!(limits(&st, &u).await.unwrap(), 1);
        let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
        crate::routes::purge::delete_movements(&mut tx, fx.owner, None)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(limits(&st, &u).await.unwrap(), 0);
        spend(&pool, &fx, -1500).await;
        assert_eq!(limits(&st, &u).await.unwrap(), 1);
        assert_eq!(limit_counts(&pool, &fx).await, (2, 2));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn limit_equal_not_below(pool: PgPool) {
        let (st, fx) = setup(pool.clone()).await;
        limit(&pool, &fx).await; // the fixture entry already puts the balance at -1000
        let u = tick_user(&pool, fx.owner).await;
        assert_eq!(limits(&st, &u).await.unwrap(), 0);
        assert_eq!(limit_counts(&pool, &fx).await, (0, 0));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn limit_archived_none(pool: PgPool) {
        let (st, fx) = setup(pool.clone()).await;
        limit(&pool, &fx).await;
        sqlx::query!("UPDATE account SET archived = true WHERE id = $1", fx.acc)
            .execute(&pool)
            .await
            .unwrap();
        spend(&pool, &fx, -1500).await;
        let u = tick_user(&pool, fx.owner).await;
        assert_eq!(limits(&st, &u).await.unwrap(), 0);
        assert_eq!(limit_counts(&pool, &fx).await, (0, 0));
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn limit_revoked_share_none(pool: PgPool) {
        let (st, fx) = setup(pool.clone()).await;
        limit(&pool, &fx).await;
        let u = tick_user(&pool, fx.owner).await;
        spend(&pool, &fx, -1500).await;
        limits(&st, &u).await.unwrap();
        sqlx::query!("DELETE FROM account_share WHERE user_id = $1", fx.viewer)
            .execute(&pool)
            .await
            .unwrap();
        spend(&pool, &fx, 10_000).await;
        limits(&st, &u).await.unwrap();
        spend(&pool, &fx, -10_000).await;
        limits(&st, &u).await.unwrap();
        assert_eq!(limit_counts(&pool, &fx).await, (2, 1));
    }

    async fn rule(pool: &PgPool, fx: &Fx, variable: bool, anchor: &str, created: &str) -> Uuid {
        let mut tx = as_user(pool, fx.owner).await.unwrap();
        let id = sqlx::query_scalar!(
            "INSERT INTO recurrence_rule (account_id, kind, amount, currency, category_id, tag_ids,
                                          description, variable, freq, anchor, created_at, created_by)
             VALUES ($1, 'expense', 5000, 'CRC', $2, ARRAY[$3]::uuid[], 'Alquiler', $4, 'monthly', $5, $6, $7)
             RETURNING id",
            fx.acc,
            fx.own_cat,
            fx.tag,
            variable,
            crate::testutil::day(&anchor),
            at(created),
            fx.owner
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        id
    }

    async fn occurrence_dates(pool: &PgPool, rule: Uuid) -> Vec<String> {
        sqlx::query_scalar!(
            r#"SELECT occurrence_date::text AS "d!" FROM entry WHERE rule_id = $1 ORDER BY occurrence_date"#,
            rule
        )
        .fetch_all(pool)
        .await
        .unwrap()
    }

    async fn entry_alerts(pool: &PgPool, user: Uuid) -> i64 {
        count(pool, user, "entry_created").await
    }

    async fn opt_in(pool: &PgPool, user: Uuid) {
        sqlx::query("UPDATE app_user SET notify_entries = true WHERE id = $1")
            .bind(user)
            .execute(pool)
            .await
            .unwrap();
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn recurring_occurrences_are_announced_to_everyone_opted_in(pool: PgPool) {
        let (st, fx) = setup(pool.clone()).await;
        opt_in(&pool, fx.owner).await;
        opt_in(&pool, fx.editor).await;
        rule(&pool, &fx, false, "2026-10-15", "2026-10-01T12:00:00Z").await;
        let u = tick_user(&pool, fx.owner).await;
        assert_eq!(
            recurring(&st, &u, at("2026-11-09T18:00:00Z"))
                .await
                .unwrap(),
            1
        );
        assert_eq!(entry_alerts(&pool, fx.owner).await, 1);
        assert_eq!(entry_alerts(&pool, fx.editor).await, 1);
        assert_eq!(entry_alerts(&pool, fx.viewer).await, 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn alerted_owner_gets_no_second_recurring_notice(pool: PgPool) {
        let (st, fx) = setup(pool.clone()).await;
        opt_in(&pool, fx.owner).await;
        rule(&pool, &fx, false, "2026-10-15", "2026-10-01T12:00:00Z").await;
        let u = tick_user(&pool, fx.owner).await;
        recurring(&st, &u, at("2026-11-09T18:00:00Z"))
            .await
            .unwrap();
        assert_eq!(entry_alerts(&pool, fx.owner).await, 1);
        assert_eq!(count(&pool, fx.owner, "recurring_created").await, 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn a_planned_entry_is_announced_once_when_its_day_comes(pool: PgPool) {
        use rust_decimal::Decimal;
        let (st, fx) = setup(pool.clone()).await;
        opt_in(&pool, fx.owner).await;
        // made yesterday for a moment already past: it was planned when created
        let mut tx = as_user(&pool, fx.owner).await.unwrap();
        sqlx::query!(
            "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, created_by, created_at)
             VALUES ($1, 'expense', $2, 'CRC', now() - interval '1 hour', $3, now() - interval '3 days')",
            fx.acc,
            Decimal::from(-500),
            fx.owner
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        // one made after its own date (an import) stays silent
        sqlx::query!(
            "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, created_by)
             VALUES ($1, 'expense', $2, 'CRC', now() - interval '1 hour', $3)",
            fx.acc,
            Decimal::from(-700),
            fx.owner
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let u = tick_user(&pool, fx.owner).await;
        assert_eq!(due_entries(&st, &u).await.unwrap(), 1);
        assert_eq!(entry_alerts(&pool, fx.owner).await, 1);
        assert_eq!(due_entries(&st, &u).await.unwrap(), 0);
        assert_eq!(entry_alerts(&pool, fx.owner).await, 1);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn an_adjustment_is_never_announced(pool: PgPool) {
        use rust_decimal::Decimal;
        let (st, fx) = setup(pool.clone()).await;
        opt_in(&pool, fx.owner).await;
        let mut tx = as_user(&pool, fx.owner).await.unwrap();
        sqlx::query!(
            "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, created_by, created_at)
             VALUES ($1, 'adjustment', $2, 'CRC', now() - interval '1 hour', $3, now() - interval '3 days')",
            fx.acc,
            Decimal::from(500),
            fx.owner
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let u = tick_user(&pool, fx.owner).await;
        assert_eq!(due_entries(&st, &u).await.unwrap(), 0);
        assert_eq!(entry_alerts(&pool, fx.owner).await, 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn job_catches_up_once(pool: PgPool) {
        let (st, fx) = setup(pool.clone()).await;
        let id = rule(&pool, &fx, false, "2026-08-15", "2026-08-01T12:00:00Z").await;
        let u = tick_user(&pool, fx.owner).await;
        let now = at("2026-11-09T18:00:00Z");
        assert_eq!(recurring(&st, &u, now).await.unwrap(), 3);
        assert_eq!(recurring(&st, &u, now).await.unwrap(), 0);
        assert_eq!(
            occurrence_dates(&pool, id).await,
            ["2026-08-15", "2026-09-15", "2026-10-15"]
        );
        let e = sqlx::query!(
            "SELECT amount, occurred_at, time_known, review_state, created_by FROM entry
             WHERE rule_id = $1 ORDER BY occurrence_date LIMIT 1",
            id
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(e.amount.to_string(), "-5000.0000");
        assert_eq!(e.occurred_at, at("2026-08-15T06:00:00Z")); // local 00:00, UTC-6
        assert_eq!((e.time_known, e.review_state.as_str()), (false, "none"));
        assert_eq!(e.created_by, Some(fx.owner));
        let tags = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!" FROM entry_tag t JOIN entry e ON e.id = t.entry_id
               WHERE e.rule_id = $1 AND t.tag_id = $2"#,
            id,
            fx.tag
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(tags, 3);
        assert_eq!(count(&pool, fx.owner, "recurring_created").await, 3);
        let name = sqlx::query_scalar!(
            "SELECT name FROM notification WHERE owner_id = $1 AND kind = 'recurring_created' LIMIT 1",
            fx.owner
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(
            render(Kind::RecurringCreated, &name, "es"),
            "Se registró Comida"
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn job_never_before_creation(pool: PgPool) {
        let (st, fx) = setup(pool.clone()).await;
        let id = rule(&pool, &fx, false, "2026-01-31", "2026-10-20T12:00:00Z").await;
        let u = tick_user(&pool, fx.owner).await;
        assert_eq!(
            recurring(&st, &u, at("2026-11-09T18:00:00Z"))
                .await
                .unwrap(),
            1
        );
        assert_eq!(occurrence_dates(&pool, id).await, ["2026-10-31"]);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn variable_uses_latest_corrected_amount(pool: PgPool) {
        let (st, fx) = setup(pool.clone()).await;
        let id = rule(&pool, &fx, true, "2026-08-15", "2026-08-01T12:00:00Z").await;
        let u = tick_user(&pool, fx.owner).await;
        recurring(&st, &u, at("2026-08-20T18:00:00Z"))
            .await
            .unwrap();
        sqlx::query!(
            "UPDATE entry SET amount = -7500, review_state = 'none' WHERE rule_id = $1",
            id
        )
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(
            recurring(&st, &u, at("2026-10-20T18:00:00Z"))
                .await
                .unwrap(),
            2
        );
        let rows = sqlx::query!(
            "SELECT amount, review_state FROM entry WHERE rule_id = $1 ORDER BY occurrence_date",
            id
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        let got: Vec<_> = rows
            .iter()
            .map(|r| (r.amount.to_string(), r.review_state.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                ("-7500.0000".to_string(), "none"),
                ("-7500.0000".to_string(), "unreviewed"),
                ("-7500.0000".to_string(), "unreviewed"),
            ]
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn concurrent_ticks_no_dupes(pool: PgPool) {
        let (st, fx) = setup(pool.clone()).await;
        let id = rule(&pool, &fx, false, "2026-08-15", "2026-08-01T12:00:00Z").await;
        let u = tick_user(&pool, fx.owner).await;
        let now = at("2026-11-09T18:00:00Z");
        let (a, b) = tokio::join!(recurring(&st, &u, now), recurring(&st, &u, now));
        assert_eq!(a.unwrap() + b.unwrap(), 3);
        assert_eq!(occurrence_dates(&pool, id).await.len(), 3);
        assert_eq!(count(&pool, fx.owner, "recurring_created").await, 3);
    }

    async fn done_through(pool: &PgPool, rule: Uuid) -> Option<Date> {
        sqlx::query_scalar!(
            "SELECT done_through FROM recurrence_rule WHERE id = $1",
            rule
        )
        .fetch_one(pool)
        .await
        .unwrap()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn deleted_occurrence_not_recreated(pool: PgPool) {
        let (st, fx) = setup(pool.clone()).await;
        let id = rule(&pool, &fx, false, "2026-08-15", "2026-08-01T12:00:00Z").await;
        let u = tick_user(&pool, fx.owner).await;
        let now = at("2026-11-09T18:00:00Z");
        assert_eq!(recurring(&st, &u, now).await.unwrap(), 3);
        sqlx::query!(
            "DELETE FROM entry WHERE rule_id = $1 AND occurrence_date = '2026-09-15'",
            id
        )
        .execute(&pool)
        .await
        .unwrap();
        assert_eq!(
            recurring(&st, &u, at("2026-11-20T18:00:00Z"))
                .await
                .unwrap(),
            1,
            "only Nov 15 is new"
        );
        assert_eq!(
            occurrence_dates(&pool, id).await,
            ["2026-08-15", "2026-10-15", "2026-11-15"]
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn job_work_bounded(pool: PgPool) {
        let (st, fx) = setup(pool.clone()).await;
        let id = rule(&pool, &fx, false, "2026-08-15", "2026-08-01T12:00:00Z").await;
        let u = tick_user(&pool, fx.owner).await;
        let now = at("2026-11-09T18:00:00Z");
        assert_eq!(done_through(&pool, id).await, None);
        recurring(&st, &u, now).await.unwrap();
        assert_eq!(
            done_through(&pool, id).await,
            Some(crate::testutil::day("2026-11-09"))
        );
        let version = || {
            sqlx::query_scalar!(
                r#"SELECT xmin::text AS "x!" FROM recurrence_rule WHERE id = $1"#,
                id
            )
        };
        let before = version().fetch_one(&pool).await.unwrap();
        assert_eq!(recurring(&st, &u, now).await.unwrap(), 0);
        assert_eq!(occurrence_dates(&pool, id).await.len(), 3);
        assert_eq!(
            version().fetch_one(&pool).await.unwrap(),
            before,
            "no write at all"
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn patch_schedule_no_backfill(pool: PgPool) {
        let (st, fx) = setup(pool.clone()).await;
        let id = rule(&pool, &fx, false, "2026-08-15", "2026-08-01T12:00:00Z").await;
        let u = tick_user(&pool, fx.owner).await;
        assert_eq!(
            recurring(&st, &u, at("2026-10-20T18:00:00Z"))
                .await
                .unwrap(),
            3
        );
        let uri = format!("/api/rules/{id}");
        let today = crate::state::local_date(OffsetDateTime::now_utc(), &u.timezone);
        for patch in [
            json!({"anchor": "2026-08-20"}),
            json!({"freq": "weekly"}),
            json!({"interval": 1, "end_date": "2099-01-01"}),
        ] {
            let (s, b) = api(&st, "owner@x.io", Method::PATCH, &uri, patch).await;
            assert_eq!(s, StatusCode::OK, "{b}");
            recurring(&st, &u, OffsetDateTime::now_utc()).await.unwrap();
        }
        let before_today = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!" FROM entry WHERE rule_id = $1 AND occurrence_date < $2"#,
            id,
            today
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(
            before_today, 3,
            "nothing new before today, the old three stay"
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn rule_dates_year_bounds(pool: PgPool) {
        let (st, fx) = setup(pool).await;
        for (anchor, end) in [
            ("1999-12-31", None),
            ("2101-01-01", None),
            ("2026-01-01", Some("2101-01-01")),
        ] {
            let body = json!({"account_id": fx.acc, "kind": "expense", "amount": "5",
                "freq": "monthly", "anchor": anchor, "end_date": end});
            let (s, b) = api(&st, "owner@x.io", Method::POST, "/api/rules", body).await;
            assert_eq!(
                (s, b["code"].as_str()),
                (StatusCode::BAD_REQUEST, Some("invalid_date")),
                "{anchor}"
            );
        }
        let body = json!({"account_id": fx.acc, "kind": "expense", "amount": "5",
            "freq": "monthly", "anchor": "2000-01-01", "end_date": "2100-12-31"});
        let (s, b) = api(&st, "owner@x.io", Method::POST, "/api/rules", body).await;
        assert_eq!(s, StatusCode::CREATED, "{b}");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn deleted_tag_does_not_block(pool: PgPool) {
        let (st, fx) = setup(pool.clone()).await;
        let id = rule(&pool, &fx, false, "2026-10-15", "2026-10-01T12:00:00Z").await;
        let mut tx = as_user(&pool, fx.owner).await.unwrap();
        sqlx::query!("DELETE FROM tag WHERE id = $1", fx.tag)
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let stale = sqlx::query_scalar!(
            "SELECT cardinality(tag_ids) FROM recurrence_rule WHERE id = $1",
            id
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(stale, Some(1), "the rule still names the deleted tag");
        let u = tick_user(&pool, fx.owner).await;
        assert_eq!(
            recurring(&st, &u, at("2026-11-09T18:00:00Z"))
                .await
                .unwrap(),
            1
        );
        assert_eq!(occurrence_dates(&pool, id).await, ["2026-10-15"]);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn rules_authz(pool: PgPool) {
        let (st, fx) = setup(pool.clone()).await;
        // A rule never reaches before its creation (the real clock), so the schedule starts today.
        let today = crate::state::local_date(OffsetDateTime::now_utc(), "America/Costa_Rica");
        let body = json!({"account_id": fx.acc, "kind": "expense", "amount": "5000",
            "description": "Alquiler", "freq": "monthly", "anchor": today.to_string()});
        let (s, b) = api(&st, "viewer@x.io", Method::POST, "/api/rules", body.clone()).await;
        assert_eq!(s, StatusCode::FORBIDDEN, "{b}");
        let (s, _) = api(
            &st,
            "stranger@x.io",
            Method::POST,
            "/api/rules",
            body.clone(),
        )
        .await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        let (s, b) = api(&st, "owner@x.io", Method::POST, "/api/rules", body).await;
        assert_eq!(s, StatusCode::CREATED, "{b}");
        assert_eq!(
            (b["amount"].as_str(), b["interval"].as_i64()),
            (Some("5000.00"), Some(1))
        );
        let uri = format!("/api/rules/{}", b["id"].as_str().unwrap());
        let id: Uuid = b["id"].as_str().unwrap().parse().unwrap();

        let list = |who| api(&st, who, Method::GET, "/api/rules", json!(null));
        assert_eq!(list("stranger@x.io").await.1, json!([]));
        assert_eq!(list("viewer@x.io").await.1.as_array().unwrap().len(), 1);
        for (m, body) in [
            (Method::PATCH, json!({"amount": "1"})),
            (Method::DELETE, json!(null)),
        ] {
            let (s, _) = api(&st, "stranger@x.io", m.clone(), &uri, body.clone()).await;
            assert_eq!(s, StatusCode::NOT_FOUND, "{m}");
            let (s, _) = api(&st, "viewer@x.io", m.clone(), &uri, body).await;
            assert_eq!(s, StatusCode::FORBIDDEN, "{m}");
        }
        let (s, b) = api(
            &st,
            "editor@x.io",
            Method::PATCH,
            &uri,
            json!({"amount": "6000", "end_date": "2027-01-01"}),
        )
        .await;
        assert_eq!(
            (s, b["amount"].as_str(), b["end_date"].as_str()),
            (StatusCode::OK, Some("6000.00"), Some("2027-01-01")),
            "{b}"
        );
        let (s, b) = api(
            &st,
            "editor@x.io",
            Method::PATCH,
            &uri,
            json!({"end_date": "2026-01-01"}),
        )
        .await;
        assert_eq!(
            (s, b["code"].as_str()),
            (StatusCode::BAD_REQUEST, Some("invalid_end_date"))
        );
        let (s, _) = api(
            &st,
            "owner@x.io",
            Method::PATCH,
            &uri,
            json!({"end_date": null, "interval": 2}),
        )
        .await;
        assert_eq!(s, StatusCode::OK);

        // the editor's tick leaves the rule to the owner; the owner's tick creates, the editor still sees it
        let now = OffsetDateTime::now_utc() + time::Duration::days(2);
        assert_eq!(
            recurring(&st, &tick_user(&pool, fx.editor).await, now)
                .await
                .unwrap(),
            0
        );
        assert_eq!(
            recurring(&st, &tick_user(&pool, fx.owner).await, now)
                .await
                .unwrap(),
            1
        );
        let (s, b) = api(&st, "owner@x.io", Method::DELETE, &uri, json!(null)).await;
        assert_eq!(s, StatusCode::OK, "{b}");
        let kept = sqlx::query!(
            "SELECT count(*) AS \"n!\", count(rule_id) AS \"linked!\" FROM entry WHERE description = 'Alquiler'"
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(
            (kept.n, kept.linked),
            (1, 0),
            "past occurrence stays, unlinked"
        );
        let _ = id;
    }

    /// The October occurrence of a fixed 5000 rule, fulfilled by a (stored) bank mail for 5100.
    async fn fulfilled_occurrence(st: &AppState, pool: &PgPool, fx: &Fx) -> (Uuid, Uuid) {
        let rule = rule(pool, fx, false, "2026-10-15", "2026-10-01T12:00:00Z").await;
        let u = tick_user(pool, fx.owner).await;
        recurring(st, &u, at("2026-11-09T18:00:00Z")).await.unwrap();
        let entry = sqlx::query_scalar!("SELECT id FROM entry WHERE rule_id = $1", rule)
            .fetch_one(pool)
            .await
            .unwrap();
        let src = sqlx::query_scalar!(
            "INSERT INTO mail_source (owner_id, address, state, since) VALUES ($1, 'm@x.io', 'active', '2025-01-01') RETURNING id",
            fx.owner
        )
        .fetch_one(pool)
        .await
        .unwrap();
        let msg = sqlx::query_scalar!(
            "INSERT INTO inbound_message (owner_id, source_id, x_gm_msgid, internal_date, outcome, entry_id, booked_at)
             VALUES ($1, $2, 1, now(), 'txn', $3, now()) RETURNING id",
            fx.owner,
            src,
            entry
        )
        .fetch_one(pool)
        .await
        .unwrap();
        sqlx::query!(
            "UPDATE entry SET inbound_message_id = $2, amount = -5100, time_known = true WHERE id = $1",
            entry,
            msg
        )
        .execute(pool)
        .await
        .unwrap();
        (rule, entry)
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn unlinking_a_fulfilled_occurrence_leaves_it_pending_again(pool: PgPool) {
        let (st, fx) = setup(pool.clone()).await;
        let (rule, entry) = fulfilled_occurrence(&st, &pool, &fx).await;
        let uri = format!("/api/entries/{entry}/unlink-rule");
        // the entries list says which occurrence it is
        let (_, list) = api(
            &st,
            "viewer@x.io",
            Method::GET,
            "/api/entries?from=2026-10-01&to=2026-11-01",
            json!(null),
        )
        .await;
        let shown = list
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["id"] == json!(entry))
            .unwrap();
        assert_eq!(
            (shown["rule_id"].as_str(), shown["occurrence_date"].as_str()),
            (Some(rule.to_string().as_str()), Some("2026-10-15"))
        );
        assert_eq!(
            api(&st, "stranger@x.io", Method::POST, &uri, json!(null))
                .await
                .0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            api(&st, "viewer@x.io", Method::POST, &uri, json!(null))
                .await
                .0,
            StatusCode::FORBIDDEN
        );
        let (s, b) = api(&st, "editor@x.io", Method::POST, &uri, json!(null)).await;
        assert_eq!(
            (s, &b["rule_id"], b["amount"].as_str()),
            (StatusCode::OK, &json!(null), Some("-5100.0000")),
            "{b}"
        );
        // the job had passed 15/10: its occurrence is there again, as the job makes it
        let again = sqlx::query!(
            "SELECT id, amount, review_state, inbound_message_id FROM entry WHERE rule_id = $1 AND occurrence_date = '2026-10-15'",
            rule
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_ne!(again.id, entry);
        assert_eq!(
            (
                again.amount.to_string(),
                again.review_state.as_str(),
                again.inbound_message_id
            ),
            ("-5000.0000".to_string(), "none", None)
        );
        // twice is the same; a plain planned occurrence unlinked is not made again
        let (s, _) = api(&st, "owner@x.io", Method::POST, &uri, json!(null)).await;
        assert_eq!(s, StatusCode::OK);
        let (s, _) = api(
            &st,
            "owner@x.io",
            Method::POST,
            &format!("/api/entries/{}/unlink-rule", again.id),
            json!(null),
        )
        .await;
        assert_eq!(s, StatusCode::OK);
        let linked = sqlx::query_scalar!(
            r#"SELECT count(*) AS "n!" FROM entry WHERE rule_id = $1"#,
            rule
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(linked, 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn match_days_is_set_through_the_rule(pool: PgPool) {
        let (st, fx) = setup(pool.clone()).await;
        let id = rule(&pool, &fx, false, "2026-10-15", "2026-10-01T12:00:00Z").await;
        let uri = format!("/api/rules/{id}");
        let (_, b) = api(&st, "viewer@x.io", Method::GET, "/api/rules", json!(null)).await;
        assert_eq!(b[0]["match_days"], 5);
        let patch = |who, d| api(&st, who, Method::PATCH, &uri, json!({"match_days": d}));
        assert_eq!(patch("viewer@x.io", 7).await.0, StatusCode::FORBIDDEN);
        assert_eq!(patch("stranger@x.io", 7).await.0, StatusCode::NOT_FOUND);
        assert_eq!(
            patch("owner@x.io", 16).await.1["code"],
            "invalid_match_days"
        );
        let (s, b) = patch("editor@x.io", 7).await;
        assert_eq!((s, &b["match_days"]), (StatusCode::OK, &json!(7)));
        let create = |d| {
            api(
                &st,
                "owner@x.io",
                Method::POST,
                "/api/rules",
                json!({"account_id": fx.acc, "kind": "expense", "amount": "10", "freq": "monthly",
                       "anchor": "2026-10-28", "match_days": d}),
            )
        };
        assert_eq!(create(json!(16)).await.1["code"], "invalid_match_days");
        let (s, b) = create(json!(9)).await;
        assert_eq!(
            (s, &b["match_days"]),
            (StatusCode::CREATED, &json!(9)),
            "{b}"
        );
        let (s, b) = api(
            &st,
            "owner@x.io",
            Method::POST,
            "/api/rules",
            json!({"account_id": fx.acc, "kind": "expense", "amount": "10", "freq": "monthly",
                   "anchor": "2026-10-28"}),
        )
        .await;
        assert_eq!(
            (s, &b["match_days"]),
            (StatusCode::CREATED, &json!(5)),
            "{b}"
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn amount_tolerance_is_set_through_the_rule(pool: PgPool) {
        let (st, fx) = setup(pool.clone()).await;
        let id = rule(&pool, &fx, false, "2026-10-15", "2026-10-01T12:00:00Z").await;
        let uri = format!("/api/rules/{id}");
        let (_, b) = api(&st, "viewer@x.io", Method::GET, "/api/rules", json!(null)).await;
        assert_eq!(b[0]["amount_tolerance"], json!(null));
        let patch = |who, t| {
            api(
                &st,
                who,
                Method::PATCH,
                &uri,
                json!({"amount_tolerance": t}),
            )
        };
        assert_eq!(
            patch("viewer@x.io", json!("5")).await.0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            patch("stranger@x.io", json!("5")).await.0,
            StatusCode::NOT_FOUND
        );
        for bad in [json!("-1"), json!("1.23456"), json!("abc"), json!(5)] {
            let (s, b) = patch("owner@x.io", bad.clone()).await;
            assert_ne!(s, StatusCode::OK, "{bad}: {b}");
        }
        assert_eq!(
            patch("owner@x.io", json!("-1")).await.1["code"],
            "invalid_amount_tolerance"
        );
        let (s, b) = patch("editor@x.io", json!("2000")).await;
        assert_eq!(
            (s, &b["amount_tolerance"]),
            (StatusCode::OK, &json!("2000.00"))
        );
        let (s, b) = patch("owner@x.io", json!("0")).await;
        assert_eq!(
            (s, &b["amount_tolerance"]),
            (StatusCode::OK, &json!("0.00"))
        );
        let (s, b) = patch("owner@x.io", json!(null)).await;
        assert_eq!((s, &b["amount_tolerance"]), (StatusCode::OK, &json!(null)));
        let create = |t| {
            api(
                &st,
                "owner@x.io",
                Method::POST,
                "/api/rules",
                json!({"account_id": fx.acc, "kind": "expense", "amount": "10", "freq": "monthly",
                       "anchor": "2026-10-28", "amount_tolerance": t}),
            )
        };
        assert_eq!(
            create(json!("-0.01")).await.1["code"],
            "invalid_amount_tolerance"
        );
        let (s, b) = create(json!("5000")).await;
        assert_eq!(
            (s, &b["amount_tolerance"]),
            (StatusCode::CREATED, &json!("5000.00")),
            "{b}"
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn entry_with_repeat_creates_rule(pool: PgPool) {
        let (st, fx) = setup(pool.clone()).await;
        let mut body = new_entry(
            fx.acc,
            "k1",
            json!({"occurred_at": "2026-11-09T10:00", "description": "Streamio",
            "category_id": fx.own_cat, "repeat": {"freq": "monthly", "interval": 1, "variable": true}}),
        );
        let (s, b) = api(
            &st,
            "owner@x.io",
            Method::POST,
            "/api/entries",
            body.clone(),
        )
        .await;
        assert_eq!(s, StatusCode::CREATED, "{b}");
        let entry: Uuid = b["id"].as_str().unwrap().parse().unwrap();
        let (s, _) = api(
            &st,
            "owner@x.io",
            Method::POST,
            "/api/entries",
            body.clone(),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "a retry is not a second rule");
        let (_, rules) = api(&st, "owner@x.io", Method::GET, "/api/rules", json!(null)).await;
        let rules = rules.as_array().unwrap();
        assert_eq!(rules.len(), 1);
        let r = &rules[0];
        assert_eq!(
            (
                r["anchor"].as_str(),
                r["amount"].as_str(),
                r["variable"].as_bool(),
                r["description"].as_str()
            ),
            (
                Some("2026-11-09"),
                Some("10.00"),
                Some(true),
                Some("Streamio")
            )
        );
        let rid: Uuid = r["id"].as_str().unwrap().parse().unwrap();
        let e = sqlx::query!(
            "SELECT rule_id, occurrence_date::text AS d FROM entry WHERE id = $1",
            entry
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!((e.rule_id, e.d.as_deref()), (Some(rid), Some("2026-11-09")));
        // the first occurrence is the entry itself: the job adds nothing for its day
        let u = tick_user(&pool, fx.owner).await;
        assert_eq!(
            recurring(&st, &u, at("2026-11-09T20:00:00Z"))
                .await
                .unwrap(),
            0
        );
        for bad in [
            json!({"freq": "monthly", "interval": 0}),
            json!({"freq": "weekly", "end_date": "2026-11-01"}),
        ] {
            body["repeat"] = bad;
            body["idempotency_key"] = json!("k2");
            let (s, _) = api(
                &st,
                "owner@x.io",
                Method::POST,
                "/api/entries",
                body.clone(),
            )
            .await;
            assert_eq!(s, StatusCode::BAD_REQUEST);
        }
    }

    fn at(s: &str) -> OffsetDateTime {
        crate::testutil::at(s)
    }

    async fn spend_on(pool: &PgPool, fx: &Fx, amount: i32, when: &str) -> Uuid {
        use rust_decimal::Decimal;
        let mut tx = as_user(pool, fx.owner).await.unwrap();
        let id = sqlx::query_scalar!(
            "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, category_id, created_by)
             VALUES ($1, 'expense', $2, 'CRC', $3, $4, $5) RETURNING id",
            fx.acc,
            Decimal::from(-amount),
            at(when),
            fx.own_cat,
            fx.owner
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        id
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn notices_follow_a_start_day_of_15(pool: PgPool) {
        use rust_decimal::Decimal;
        let (st, fx) = setup(pool.clone()).await;
        let mut u = tick_user(&pool, fx.owner).await;
        u.month_start_day = 15;
        let mut tx = as_user(&pool, fx.owner).await.unwrap();
        let start = crate::testutil::day("2026-11-01");
        let id = sqlx::query_scalar!(
            "INSERT INTO budget (owner_id, name, category_id, start_month) VALUES (pw_uid(), 'Comida', $1, $2) RETURNING id",
            fx.own_cat, start
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        sqlx::query!(
            "INSERT INTO budget_limit (budget_id, from_month, amount, carry, category_id)
             VALUES ($1, $2, $3, false, $4)",
            id,
            start,
            Decimal::from(1000),
            fx.own_cat
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let now = at("2026-11-20T18:00:00Z");
        // 5 Nov is the previous financial period: it must not count towards 15 Nov - 14 Dec.
        spend_on(&pool, &fx, 900, "2026-11-05T18:00:00Z").await;
        assert_eq!(budget_thresholds(&st, &u, now).await.unwrap(), 0);
        spend_on(&pool, &fx, 800, "2026-11-16T18:00:00Z").await;
        assert_eq!(budget_thresholds(&st, &u, now).await.unwrap(), 1);
        // the report of the period that just closed fires on the 15th, not the 1st
        assert!(!monthly(&st, &u, at("2026-11-01T13:00:00Z")).await.unwrap());
        assert!(monthly(&st, &u, at("2026-11-15T13:00:00Z")).await.unwrap());
        let name = sqlx::query_scalar!(
            "SELECT name FROM notification WHERE owner_id = $1 AND kind = 'report_ready'",
            fx.owner
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(name, "2026-10");
        // switching from the calendar month: its 2026-10 report was sent on 1 Nov, the 15 Oct - 14 Nov one still comes
        u.month_start_day = 1;
        assert!(monthly(&st, &u, at("2026-11-01T13:00:00Z")).await.unwrap());
        assert_eq!(count(&pool, fx.owner, "report_ready").await, 2);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn thresholds_once_per_month(pool: PgPool) {
        use rust_decimal::Decimal;
        let (st, fx) = setup(pool.clone()).await;
        let u = tick_user(&pool, fx.owner).await;
        let mut tx = as_user(&pool, fx.owner).await.unwrap();
        // "Comida" has Oct 15's 1000 in the fixture; the closed month must stay silent
        for (name, start, limit) in [("Comida", "2026-11-01", 1000), ("Viejo", "2026-10-01", 100)] {
            let start = crate::testutil::day(start);
            let id = sqlx::query_scalar!(
                "INSERT INTO budget (owner_id, name, category_id, start_month) VALUES (pw_uid(), $1, $2, $3) RETURNING id",
                name, fx.own_cat, start
            )
            .fetch_one(&mut *tx)
            .await
            .unwrap();
            sqlx::query!(
                "INSERT INTO budget_limit (budget_id, from_month, amount, carry, category_id)
                 VALUES ($1, $2, $3, false, $4)",
                id,
                start,
                Decimal::from(limit),
                fx.own_cat
            )
            .execute(&mut *tx)
            .await
            .unwrap();
        }
        tx.commit().await.unwrap();
        let now = at("2026-11-20T18:00:00Z");
        spend_on(&pool, &fx, 790, "2026-11-05T18:00:00Z").await;
        assert_eq!(budget_thresholds(&st, &u, now).await.unwrap(), 2); // Viejo: 790 spent of 100 available
        let viejo = (
            count(&pool, fx.owner, "budget_80").await,
            count(&pool, fx.owner, "budget_100").await,
        );
        assert_eq!(viejo, (1, 1));
        spend_on(&pool, &fx, 10, "2026-11-06T18:00:00Z").await; // Comida at exactly 80 %
        assert_eq!(budget_thresholds(&st, &u, now).await.unwrap(), 1);
        assert_eq!(budget_thresholds(&st, &u, now).await.unwrap(), 0);
        let last = spend_on(&pool, &fx, 200, "2026-11-07T18:00:00Z").await; // exactly 100 %
        assert_eq!(budget_thresholds(&st, &u, now).await.unwrap(), 1);
        // spending drops and rises again: no second notice
        let mut tx = as_user(&pool, fx.owner).await.unwrap();
        sqlx::query!("DELETE FROM entry WHERE id = $1", last)
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(budget_thresholds(&st, &u, now).await.unwrap(), 0);
        spend_on(&pool, &fx, 200, "2026-11-08T18:00:00Z").await;
        assert_eq!(budget_thresholds(&st, &u, now).await.unwrap(), 0);
        assert_eq!(count(&pool, fx.owner, "budget_80").await, 2);
        assert_eq!(count(&pool, fx.owner, "budget_100").await, 2);
        let text = sqlx::query_scalar!(
            "SELECT name FROM notification WHERE owner_id = $1 AND kind = 'budget_80' ORDER BY name",
            fx.owner
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(text, ["Comida", "Viejo"]);
        // a backdated entry into a closed month does not notify; a new month fires again
        spend_on(&pool, &fx, 5000, "2026-10-20T18:00:00Z").await;
        assert_eq!(budget_thresholds(&st, &u, now).await.unwrap(), 0);
        assert_eq!(
            budget_thresholds(&st, &u, at("2026-12-01T18:00:00Z"))
                .await
                .unwrap(),
            0
        );
        spend_on(&pool, &fx, 900, "2026-12-02T18:00:00Z").await;
        assert_eq!(
            budget_thresholds(&st, &u, at("2026-12-03T18:00:00Z"))
                .await
                .unwrap(),
            3 // Comida 80 %, Viejo 80 + 100 % (carry is off)
        );
    }

    #[test]
    fn report_due_rules() {
        let cr = "America/Costa_Rica";
        assert_eq!(report_due(at("2026-11-01T12:59:00Z"), cr, 1), None);
        assert_eq!(
            report_due(at("2026-11-01T13:00:00Z"), cr, 1).as_deref(),
            Some("2026-10")
        );
        assert_eq!(report_due(at("2026-11-02T13:00:00Z"), cr, 1), None);
        assert_eq!(
            report_due(at("2026-10-31T22:00:00Z"), "Asia/Tokyo", 1).as_deref(),
            Some("2026-10")
        );
        assert_eq!(
            report_due(at("2027-01-01T13:00:00Z"), cr, 1).as_deref(),
            Some("2026-12")
        );
        // start day 15: the period 15 Oct - 14 Nov closes on 15 Nov and is named October.
        assert_eq!(report_due(at("2026-11-01T13:00:00Z"), cr, 15), None);
        assert_eq!(
            report_due(at("2026-11-15T13:00:00Z"), cr, 15).as_deref(),
            Some("2026-10")
        );
        assert_eq!(
            report_due(at("2027-01-15T13:00:00Z"), cr, 15).as_deref(),
            Some("2026-12")
        );
    }

    async fn deliveries(pool: &PgPool) -> Vec<String> {
        sqlx::query_scalar!("SELECT channel FROM delivery")
            .fetch_all(pool)
            .await
            .unwrap()
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn report_once_a_month(pool: PgPool) {
        let (st, fx) = setup(pool.clone()).await;
        let now = at("2026-11-01T13:00:00Z");
        let mut u = tick_user(&pool, fx.owner).await;
        assert!(monthly(&st, &u, now).await.unwrap());
        assert!(!monthly(&st, &u, now).await.unwrap());
        assert_eq!(count(&pool, fx.owner, "report_ready").await, 1);
        assert!(deliveries(&pool).await.is_empty(), "opted out: in-app only");

        u = tick_user(&pool, fx.editor).await;
        u.monthly_report = true;
        sqlx::query!(
            "INSERT INTO notification_channel (owner_id, kind, enabled, config, status)
             VALUES ($1, 'email', true, '{}', 'ok'), ($1, 'telegram', true, '{}', 'ok')",
            fx.editor
        )
        .execute(&pool)
        .await
        .unwrap();
        assert!(monthly(&st, &u, now).await.unwrap());
        assert_eq!(deliveries(&pool).await, vec!["email".to_string()]);
    }
}
