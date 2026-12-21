//! "Avisar cada movimiento": one notification per transaction a user may read, for the users who
//! opted in. Called after the commit that wrote the entry; it only enqueues (notification +
//! delivery rows), the delivery worker does the sending and the retries.

use super::{
    Fanout, Kind, New, create_for,
    message::{ENTRY_TEXT_MAX, entry_name, review_name},
};
use crate::{AppState, db::as_user, error::AppError, money};
use std::collections::BTreeSet;
use uuid::Uuid;

/// `id` is the entry just committed (a transfer: either leg). `plan` = Some(n) when it is cuota 1
/// of a new installment plan, which gets one message for the whole plan, not one per cuota.
/// Never fails the caller: a notice that cannot be queued is logged and lost.
pub async fn announce(st: &AppState, actor: Uuid, id: Uuid, plan: Option<i32>) {
    if let Err(e) = run(st, actor, &[id], plan, false).await {
        tracing::warn!(entry = %id, error = ?e, "entry notice failed");
    }
}

/// One summary notice for entries a bulk run booked ("12 movimientos importados"), instead of one each.
pub async fn announce_batch(st: &AppState, actor: Uuid, ids: &[Uuid]) {
    if let Err(e) = run(st, actor, ids, None, true).await {
        tracing::warn!(entries = ids.len(), error = ?e, "entry summary failed");
    }
}

/// `s` cut to `max` chars, with an ellipsis when something was dropped.
fn cut(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    s.chars()
        .take(max - 1)
        .chain(std::iter::once('\u{2026}'))
        .collect()
}

async fn run(
    st: &AppState,
    actor: Uuid,
    ids: &[Uuid],
    plan: Option<i32>,
    batch: bool,
) -> Result<(), AppError> {
    let mut tx = as_user(&st.pool, actor).await?;
    let mut accounts = BTreeSet::new();
    let mut shown = Vec::new();
    for &id in ids {
        let Some(e) = sqlx::query!(
            r#"SELECT e.account_id, e.transfer_pair_id, e.occurred_at > now() AS "planned!"
               FROM entry e WHERE e.id = $1"#,
            id
        )
        .fetch_optional(&mut *tx)
        .await?
        else {
            continue;
        };
        // A future-dated entry is a plan, not a transaction yet: the daily due-entries job announces it.
        if e.planned {
            continue;
        }
        shown.push(id);
        accounts.insert(e.account_id);
        if let Some(p) = e.transfer_pair_id {
            accounts.extend(
                sqlx::query_scalar!("SELECT account_id FROM entry WHERE id = $1", p)
                    .fetch_optional(&mut *tx)
                    .await?,
            );
        }
    }
    let mut watchers = BTreeSet::new();
    for a in accounts {
        watchers.extend(
            sqlx::query_scalar!(r#"SELECT w AS "w!" FROM pw_entry_watchers($1) w"#, a)
                .fetch_all(&mut *tx)
                .await?,
        );
    }
    let mut pairs = Vec::new();
    if !batch {
        for &id in &shown {
            pairs.extend(
                sqlx::query_scalar!("SELECT transfer_pair_id FROM entry WHERE id = $1", id)
                    .fetch_one(&mut *tx)
                    .await?,
            );
        }
    }
    tx.commit().await?;
    if shown.is_empty() {
        return Ok(());
    }
    for w in watchers {
        let r = if batch {
            notify_batch(st, w, &shown).await
        } else {
            let all: Vec<Uuid> = shown.iter().chain(&pairs).copied().collect();
            notify(st, w, shown[0], &all, plan).await
        };
        if let Err(e) = r {
            tracing::warn!(user = %w, error = ?e, "entry notice failed");
        }
    }
    Ok(())
}

/// Reads the entry as the recipient: what RLS hides from them (the other account of a transfer)
/// never reaches their message.
async fn notify(
    st: &AppState,
    to: Uuid,
    entry: Uuid,
    ids: &[Uuid],
    plan: Option<i32>,
) -> Result<(), AppError> {
    let lang = sqlx::query_scalar!("SELECT language FROM app_user WHERE id = $1", to)
        .fetch_one(&st.pool)
        .await?;
    let mut tx = as_user(&st.pool, to).await?;
    let rows = sqlx::query!(
        r#"SELECT e.id, e.kind, e.amount, e.currency, e.description, a.name AS account,
                  p.total AS "commission_plan_total?"
           FROM entry e JOIN account a ON a.id = e.account_id
           LEFT JOIN installment_plan p ON p.id = e.installment_plan_id AND p.commission_amount > 0
           WHERE e.id = ANY($1) ORDER BY e.amount"#,
        ids
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    let Some(first) = rows.first() else {
        return Ok(());
    };
    let es = lang == "es";
    let amount = money::fmt_locale(first.amount, &first.currency, es);
    let head = if let (Some(n), Some(total)) = (plan, first.commission_plan_total) {
        let total = money::fmt_locale(total, &first.currency, es);
        if es {
            format!("Compra a plazos {total} ({n} cuotas)")
        } else {
            format!("Installment purchase {total} ({n} payments)")
        }
    } else {
        match (plan, first.kind.as_str()) {
            (Some(n), _) if es => format!("Compra a plazos {n} \u{d7} {amount}"),
            (Some(n), _) => format!("Installment purchase {n} \u{d7} {amount}"),
            (None, "expense") => format!("\u{2212}{amount}"),
            (None, "income") => format!("+{amount}"),
            (None, _) => amount,
        }
    };
    let desc = cut(first.description.trim(), 40);
    let accounts: Vec<String> = rows.iter().map(|r| cut(&r.account, 28)).collect();
    let text = [head, desc, accounts.join(" \u{2192} ")]
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(" \u{b7} ");
    // Never lose the alert to notification.name's 200-char CHECK.
    let text = cut(&text, ENTRY_TEXT_MAX);
    create_for(
        st,
        to,
        New {
            kind: Kind::EntryCreated,
            name: &entry_name(first.kind == "income", first.id, &text),
            ref_kind: Some("entry"),
            ref_id: Some(entry),
            dedup_key: format!("entry_created:{entry}"),
        },
        Fanout::All,
    )
    .await?;
    Ok(())
}

async fn notify_batch(st: &AppState, to: Uuid, ids: &[Uuid]) -> Result<(), AppError> {
    let lang = sqlx::query_scalar!("SELECT language FROM app_user WHERE id = $1", to)
        .fetch_one(&st.pool)
        .await?;
    let mut tx = as_user(&st.pool, to).await?;
    let rows = sqlx::query!(
        r#"SELECT e.id, a.name AS account
           FROM entry e JOIN account a ON a.id = e.account_id
           WHERE e.id = ANY($1) ORDER BY e.id"#,
        ids
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    let Some(first) = rows.first() else {
        return Ok(());
    };
    let accounts: BTreeSet<String> = rows.iter().map(|r| cut(&r.account, 28)).collect();
    let n = rows.len();
    let head = if lang == "es" {
        format!("{n} movimientos importados")
    } else {
        format!("{n} transactions imported")
    };
    let text = cut(
        &format!(
            "{head} \u{b7} {}",
            accounts.into_iter().collect::<Vec<_>>().join(", ")
        ),
        ENTRY_TEXT_MAX,
    );
    create_for(
        st,
        to,
        New {
            kind: Kind::EntryCreated,
            name: &review_name(first.id, &text),
            ref_kind: Some("entry"),
            ref_id: Some(first.id),
            dedup_key: format!("entry_summary:{}", first.id),
        },
        Fanout::All,
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::{
        db::as_user,
        testutil::{self, Auth, Fx},
    };
    use axum::http::{Method, StatusCode};
    use serde_json::{Value, json};
    use sqlx::PgPool;
    use uuid::Uuid;

    async fn setup(pool: PgPool) -> (axum::Router, crate::AppState, Fx, [Auth; 4]) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st.clone(), "/nonexistent");
        let mut who = Vec::new();
        for e in ["owner", "editor", "viewer", "stranger"] {
            let c = testutil::login(app.clone(), &format!("{e}@x.io"), testutil::PW).await;
            who.push(Auth::Cookie(c));
        }
        (app, st, fx, who.try_into().ok().unwrap())
    }

    async fn patch_me(app: &axum::Router, a: &Auth, body: Value) {
        let (s, b) = testutil::call_as(app.clone(), Method::PATCH, "/api/me", a, Some(body)).await;
        assert_eq!(s, StatusCode::OK, "{b}");
    }

    async fn post(app: &axum::Router, a: &Auth, uri: &str, body: Value) {
        let (s, b) = testutil::call_as(app.clone(), Method::POST, uri, a, Some(body)).await;
        assert_eq!(s, StatusCode::CREATED, "{b}");
    }

    /// Rendered text of the user's entry notifications, and their pending external deliveries.
    async fn texts(st: &crate::AppState, u: Uuid) -> Vec<String> {
        let mut tx = as_user(&st.pool, u).await.unwrap();
        let names = sqlx::query_scalar!(
            "SELECT name FROM notification WHERE kind = 'entry_created' ORDER BY created_at"
        )
        .fetch_all(&mut *tx)
        .await
        .unwrap();
        let lang = sqlx::query_scalar!("SELECT language FROM app_user WHERE id = $1", u)
            .fetch_one(&st.pool)
            .await
            .unwrap();
        names
            .iter()
            .map(|n| crate::notify::message::render(crate::notify::Kind::EntryCreated, n, &lang))
            .collect()
    }

    fn expense(fx: &Fx, key: &str) -> Value {
        json!({"account_id": fx.acc, "kind": "expense", "amount": "12300",
               "occurred_at": "2026-01-31T15:00:00Z", "description": "Auto Mercado",
               "idempotency_key": key})
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn manual_entry_notifies_opted_in_users_with_access(pool: PgPool) {
        let (app, st, fx, [o, e, v, s]) = setup(pool).await;
        // viewer has access but no opt-in; stranger opted in but has no access
        for a in [&o, &e, &s] {
            patch_me(&app, a, json!({"notify_entries": true, "language": "es"})).await;
        }
        patch_me(&app, &e, json!({"language": "en"})).await;
        post(&app, &e, "/api/entries", expense(&fx, "k1")).await;
        assert_eq!(
            texts(&st, fx.owner).await,
            ["\u{2212}₡12\u{a0}300 · Auto Mercado · Casa"]
        );
        assert_eq!(
            texts(&st, fx.editor).await,
            ["\u{2212}₡12,300 · Auto Mercado · Casa"]
        );
        assert!(texts(&st, fx.viewer).await.is_empty());
        assert!(texts(&st, fx.stranger).await.is_empty());
        // a retry of the same request adds nothing
        let (s2, _) = testutil::call_as(
            app.clone(),
            Method::POST,
            "/api/entries",
            &e,
            Some(expense(&fx, "k1")),
        )
        .await;
        assert_eq!(s2, StatusCode::OK);
        assert_eq!(texts(&st, fx.owner).await.len(), 1);
        let _ = v;
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn default_is_off(pool: PgPool) {
        let (app, st, fx, [_, e, ..]) = setup(pool).await;
        post(&app, &e, "/api/entries", expense(&fx, "k1")).await;
        assert!(texts(&st, fx.owner).await.is_empty());
        assert!(texts(&st, fx.editor).await.is_empty());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn one_message_per_transfer_and_no_foreign_account_name(pool: PgPool) {
        let (app, st, fx, [o, e, ..]) = setup(pool).await;
        for a in [&o, &e] {
            patch_me(&app, a, json!({"notify_entries": true, "language": "es"})).await;
        }
        let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
        let other = sqlx::query_scalar!(
            "INSERT INTO account (owner_id, name, currency) VALUES ($1, 'Ahorros', 'CRC') RETURNING id",
            fx.owner
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        post(
            &app,
            &o,
            "/api/transfers",
            json!({"from_account": fx.acc, "to_account": other, "amount": "50000",
                   "occurred_at": "2026-01-31T15:00:00Z", "idempotency_key": "t1"}),
        )
        .await;
        assert_eq!(
            texts(&st, fx.owner).await,
            ["₡50\u{a0}000 · Casa \u{2192} Ahorros"]
        );
        // the editor reads "Casa" only: the other account is not theirs to see
        assert_eq!(texts(&st, fx.editor).await, ["₡50\u{a0}000 · Casa"]);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn installment_plan_is_one_message(pool: PgPool) {
        let (app, st, fx, [o, ..]) = setup(pool).await;
        patch_me(&app, &o, json!({"notify_entries": true, "language": "es"})).await;
        let mut body = expense(&fx, "p1");
        body["amount"] = json!("512000");
        body["installments"] = json!(12);
        post(&app, &o, "/api/entries", body).await;
        assert_eq!(
            texts(&st, fx.owner).await,
            ["Compra a plazos 12 × ₡42\u{a0}666,67 · Auto Mercado · Casa"]
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn commission_alert_uses_total_instead_of_multiplying_first_payment(pool: PgPool) {
        let (app, st, fx, [o, ..]) = setup(pool).await;
        patch_me(&app, &o, json!({"notify_entries": true, "language": "en"})).await;
        let mut body = expense(&fx, "plan");
        body["amount"] = json!("1200");
        body["installments"] = json!(12);
        body["commission"] = json!({"input": "3", "percent": true, "upfront": true});
        post(&app, &o, "/api/entries", body).await;
        assert_eq!(
            texts(&st, fx.owner).await,
            ["Installment purchase ₡1,236 (12 payments) · Auto Mercado · Casa"]
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn future_entry_is_not_announced(pool: PgPool) {
        let (app, st, fx, [o, ..]) = setup(pool).await;
        patch_me(&app, &o, json!({"notify_entries": true, "language": "es"})).await;
        let mut body = expense(&fx, "f1");
        body["occurred_at"] = json!("2999-01-31T15:00:00Z");
        post(&app, &o, "/api/entries", body).await;
        assert!(texts(&st, fx.owner).await.is_empty());
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn long_names_are_cut_never_dropped(pool: PgPool) {
        let (app, st, fx, [o, ..]) = setup(pool).await;
        patch_me(&app, &o, json!({"notify_entries": true, "language": "es"})).await;
        let long = "Cuenta ".to_owned() + &"x".repeat(93);
        let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
        sqlx::query!("UPDATE account SET name = $2 WHERE id = $1", fx.acc, long)
            .execute(&mut *tx)
            .await
            .unwrap();
        let other = sqlx::query_scalar!(
            "INSERT INTO account (owner_id, name, currency) VALUES ($1, $2, 'CRC') RETURNING id",
            fx.owner,
            long
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        post(
            &app,
            &o,
            "/api/transfers",
            json!({"from_account": fx.acc, "to_account": other, "amount": "50000",
                   "description": "d".repeat(200),
                   "occurred_at": "2026-01-31T15:00:00Z", "idempotency_key": "t1"}),
        )
        .await;
        let t = texts(&st, fx.owner).await;
        assert_eq!(t.len(), 1);
        assert!(
            t[0].chars().count() <= 150 && t[0].contains('\u{2026}'),
            "{t:?}"
        );
        assert!(
            t[0].ends_with('\u{2026}') || t[0].contains("\u{2192}"),
            "{t:?}"
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn watchers_are_only_listed_to_someone_who_can_read_the_account(pool: PgPool) {
        let (_, st, fx, _) = setup(pool).await;
        sqlx::query("UPDATE app_user SET notify_entries = true WHERE id = $1")
            .bind(fx.owner)
            .execute(&st.pool)
            .await
            .unwrap();
        let q = "SELECT w FROM pw_entry_watchers($1) w";
        let mut tx = as_user(&st.pool, fx.stranger).await.unwrap();
        let none: Vec<Uuid> = sqlx::query_scalar(q)
            .bind(fx.acc)
            .fetch_all(&mut *tx)
            .await
            .unwrap();
        assert!(none.is_empty());
        let mut tx = as_user(&st.pool, fx.editor).await.unwrap();
        let got: Vec<Uuid> = sqlx::query_scalar(q)
            .bind(fx.acc)
            .fetch_all(&mut *tx)
            .await
            .unwrap();
        assert_eq!(got, [fx.owner]);
    }
}
