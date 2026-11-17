//! Budgets and recurring templates from the source. Created once, mapped in `source_ref`; a rerun
//! never overwrites them (the user edits them here) and never brings back a deleted one.
use super::{
    Fail, ImportError, Seen, bump, cut, find_or_insert, heartbeat, link, load_maps, mapped,
};
use crate::{AppState, db::as_user};
use chrono::Datelike;
use import_ext::{
    plan::{plan_budget, plan_rule, series_id},
    source::{Account, Budget, Entry},
};
use serde_json::{Value, json};
use sqlx::PgConnection;
use std::collections::HashSet;
use uuid::Uuid;

fn skip(
    counts: &mut Value,
    items: &mut Vec<Value>,
    what: &str,
    kind: &str,
    id: &str,
    name: &str,
    reason: &str,
) {
    bump(counts, what, "skipped");
    items.push(
        json!({"kind": kind, "source_id": id, "name": cut(name.to_owned(), 100), "reason": reason}),
    );
}

/// Returns the skipped items for the report and whether the source refused `/budgets`.
pub(super) async fn stage(
    st: &AppState,
    user: Uuid,
    run_id: Uuid,
    src: &super::Source,
    accounts: &[Account],
    seen: &Seen,
    counts: &mut Value,
) -> Result<(Vec<Value>, bool), Fail> {
    let from = seen.today.with_day(1).unwrap_or(seen.today);
    // The token already worked for accounts, so a refusal here is a gated or missing resource:
    // the ledger import still completes and the report says budgets were not read.
    let (budgets, unavailable): (Vec<Budget>, bool) = match src
        .get_all(&format!(
            "/budgets?from={from}&to={}&per_page=500",
            seen.today
        ))
        .await
    {
        Ok(b) => (b, false),
        Err(ImportError::Unauthorized | ImportError::Unavailable) => (Vec::new(), true),
        Err(e) => return Err(e.into()),
    };
    let mut items = Vec::new();
    let mut tx = as_user(&st.pool, user).await?;
    heartbeat(&mut tx, run_id).await?;
    let maps = load_maps(&mut tx).await?;

    let mut done = HashSet::new();
    for b in &budgets {
        // One element per iteration: the series is imported once.
        if !done.insert(series_id(&b.id).to_owned()) {
            continue;
        }
        let sid = series_id(&b.id);
        let p = match plan_budget(b, &seen.main) {
            Ok(p) => p,
            Err(r) => {
                skip(counts, &mut items, "budgets", "budget", sid, &b.name, r);
                continue;
            }
        };
        let category = match maps.categories.get(&p.category) {
            Some((id, k, _)) if k == "expense" => *id,
            _ => {
                skip(
                    counts,
                    &mut items,
                    "budgets",
                    "budget",
                    sid,
                    &p.name,
                    "category_not_imported",
                );
                continue;
            }
        };
        let accs: Option<Vec<Uuid>> = if p.accounts.is_empty() {
            None
        } else {
            let found: Vec<Uuid> = p
                .accounts
                .iter()
                .filter_map(|a| maps.accounts.get(a).copied())
                .collect();
            if found.len() != p.accounts.len() {
                skip(
                    counts,
                    &mut items,
                    "budgets",
                    "budget",
                    sid,
                    &p.name,
                    "account_not_imported",
                );
                continue;
            }
            Some(found)
        };
        if let Some(local) = mapped(&mut tx, "budget", sid).await? {
            let alive = sqlx::query_scalar!(
                r#"SELECT count(*) AS "n!" FROM budget WHERE id = $1 AND owner_id = pw_uid()"#,
                local
            )
            .fetch_one(&mut *tx)
            .await?;
            if alive == 0 {
                skip(
                    counts,
                    &mut items,
                    "budgets",
                    "budget",
                    sid,
                    &p.name,
                    "deleted_locally",
                );
            } else {
                bump(counts, "budgets", "unchanged");
            }
            continue;
        }
        let id = sqlx::query_scalar!(
            "INSERT INTO budget (owner_id, name, category_id, account_ids, carry, start_month)
             VALUES (pw_uid(), $1, $2, $3, $4, $5) RETURNING id",
            p.name,
            category,
            accs.as_deref(),
            p.carry,
            crate::chrono_bridge::date_out(p.start_month)
        )
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query!(
            "INSERT INTO budget_limit (budget_id, from_month, amount, carry, category_id, account_ids)
             VALUES ($1, $2, $3, $4, $5, $6)",
            id,
            crate::chrono_bridge::date_out(p.start_month),
            p.limit,
            p.carry,
            category,
            accs.as_deref()
        )
        .execute(&mut *tx)
        .await?;
        link(&mut tx, user, "budget", sid, id).await?;
        bump(counts, "budgets", "created");
    }

    let cur = |a: &str| {
        accounts
            .iter()
            .find(|x| x.id == a)
            .map(|x| x.currency.code.as_str())
    };
    let mut done = HashSet::new();
    let templates = seen
        .templates
        .iter()
        .filter(|e: &&Entry| done.insert(e.id.clone()));
    for e in templates {
        let name = e.desc.as_deref().unwrap_or("");
        let (Some(&account), Some(currency)) = (maps.accounts.get(&e.account), cur(&e.account))
        else {
            skip(
                counts,
                &mut items,
                "rules",
                "rule",
                &e.id,
                name,
                "account_not_imported",
            );
            continue;
        };
        let p = match plan_rule(e, currency) {
            Ok(p) => p,
            Err(r) => {
                skip(counts, &mut items, "rules", "rule", &e.id, name, r);
                continue;
            }
        };
        if let Some(local) = mapped(&mut tx, "rule", &p.source_id).await? {
            let alive = sqlx::query_scalar!(
                r#"SELECT count(*) AS "n!" FROM recurrence_rule WHERE id = $1"#,
                local
            )
            .fetch_one(&mut *tx)
            .await?;
            if alive == 0 {
                skip(
                    counts,
                    &mut items,
                    "rules",
                    "rule",
                    &e.id,
                    name,
                    "deleted_locally",
                );
            } else {
                bump(counts, "rules", "unchanged");
            }
            continue;
        }
        let kind = p.kind.as_str();
        let category = rule_category(&mut tx, &maps, user, kind, p.category.as_deref()).await?;
        let mut tags: Vec<Uuid> = p
            .tags
            .iter()
            .filter_map(|t| maps.tags.get(t).copied())
            .collect();
        tags.sort();
        tags.dedup();
        let id = sqlx::query_scalar!(
            "INSERT INTO recurrence_rule (account_id, kind, amount, currency, category_id, tag_ids, description,
                                          freq, interval, anchor, done_through, created_by)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, pw_uid()) RETURNING id",
            account,
            kind,
            p.amount,
            currency,
            category,
            &tags,
            p.description,
            p.freq,
            p.interval,
            crate::chrono_bridge::date_out(p.anchor),
            seen.today
        )
        .fetch_one(&mut *tx)
        .await?;
        link(&mut tx, user, "rule", &p.source_id, id).await?;
        bump(counts, "rules", "created");
    }
    tx.commit().await?;
    Ok((items, unavailable))
}

async fn rule_category(
    tx: &mut PgConnection,
    maps: &super::Maps,
    user: Uuid,
    kind: &str,
    src: Option<&str>,
) -> Result<Option<Uuid>, Fail> {
    Ok(match src.and_then(|s| maps.categories.get(s)) {
        Some((id, k, _)) if k == kind => Some(*id),
        Some((_, _, name)) => Some(find_or_insert(tx, user, Some(kind), name).await?.0),
        None => None,
    })
}
