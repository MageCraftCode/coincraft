//! Diff report: the source's own totals against the local ledger, read-only on both sides.
//! Amounts live in the report returned to the owner only; logs get counts.
//! A check that cannot run is a failed check, never a skipped one.
use super::Source;
use super::run::{Fail, Seen, heartbeat, load_maps};
use crate::{AppState, db::as_user};
use chrono::{Datelike, Duration, NaiveDate};
use import_ext::source::{Account, Category, CategorySum, display_name, exact};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// Month mismatches kept in the report; the total is always given.
const MAX_MISMATCHES: usize = 200;

fn fmt(d: Decimal) -> String {
    format!("{:.2}", d.round_dp(2))
}

fn next_month(d: NaiveDate) -> NaiveDate {
    let (y, m) = if d.month() == 12 {
        (d.year() + 1, 1)
    } else {
        (d.year(), d.month() + 1)
    };
    NaiveDate::from_ymd_opt(y, m, 1).unwrap_or(d)
}

/// (month, SOURCE category id ("" = none), "expense" | "income"). Keyed by the source category
/// so merged categories are compared one by one, exactly.
type Cell = (String, String, &'static str);

#[allow(clippy::too_many_arguments)]
pub(super) async fn build(
    st: &AppState,
    user: Uuid,
    run_id: Uuid,
    src: &Source,
    accounts: &[Account],
    categories: &[Category],
    seen: &Seen,
    counts: &mut Value,
) -> Result<Value, Fail> {
    // Source month sums first, with a heartbeat per month in its own short transaction.
    let mut sums: Vec<(String, Vec<CategorySum>)> = Vec::new();
    if let Some(first) = seen.first {
        let mut m = NaiveDate::from_ymd_opt(first.year(), first.month(), 1).unwrap_or(first);
        while m <= seen.today {
            let mut tx = as_user(&st.pool, user).await?;
            heartbeat(&mut tx, run_id).await?;
            tx.commit().await?;
            let last = next_month(m) - Duration::days(1);
            let rows: Vec<CategorySum> = src
                .get(&format!(
                    "/categories/sums?from={m}&to={last}&currency={}",
                    seen.main
                ))
                .await?;
            sums.push((m.format("%Y-%m").to_string(), rows));
            m = next_month(m);
        }
    }

    let mut tx = as_user(&st.pool, user).await?;
    let maps = load_maps(&mut tx).await?;

    let mut balances = Vec::new();
    let mut entry_counts = Vec::new();
    let mut not_fetched = 0i64;
    for a in accounts {
        let name = display_name(&a.name, a.name_override.as_deref());
        let want = a.balance.as_deref().and_then(exact);
        not_fetched +=
            (a.count.unwrap_or(0) - seen.fetched.get(&a.id).copied().unwrap_or(0)).max(0);
        let Some(&local) = maps.accounts.get(&a.id) else {
            let row = json!({
                "account_id": null, "name": name, "currency": a.currency.code, "source": want.map(fmt),
                "ok": false, "reason": "not_imported",
            });
            balances.push(row.clone());
            entry_counts.push(row);
            continue;
        };
        let got = sqlx::query_scalar!("SELECT pw_account_balance($1)", local)
            .fetch_one(&mut *tx)
            .await?
            .unwrap_or_default();
        balances.push(match want {
            // To the cent (local is rounded to 2 dp); the exact difference is always shown.
            Some(want) => json!({
                "account_id": local, "name": name, "currency": a.currency.code,
                "source": fmt(want), "local": fmt(got),
                "diff": (got - want).normalize().to_string(),
                "ok": got.round_dp(2) == want.round_dp(2),
            }),
            None => json!({
                "account_id": local, "name": name, "currency": a.currency.code,
                "source": null, "local": fmt(got),
                "ok": false, "reason": "no_source_balance",
            }),
        });

        let c = sqlx::query!(
            r#"SELECT count(*) FILTER (WHERE s.local_id IS NOT NULL) AS "imported!",
                      count(*) FILTER (WHERE s.local_id IS NULL) AS "added!"
               FROM entry e JOIN account ac ON ac.id = e.account_id AND ac.owner_id = pw_uid()
               LEFT JOIN source_ref s ON s.local_id = e.id AND s.kind = 'entry'
                    AND s.owner_id = pw_uid()
               WHERE e.account_id = $1"#,
            local
        )
        .fetch_one(&mut *tx)
        .await?;
        let skipped = seen.skipped.get(&a.id);
        // Only templates and future entries are expected to be absent locally; any other planner
        // skip (bad amount, bad date, zero amount) is a lost entry and stays unexplained.
        let skipped_n: i64 = skipped.map_or(0, |m| {
            m.iter()
                .filter(|(k, _)| matches!(**k, "template" | "future"))
                .map(|(_, n)| n)
                .sum()
        });
        let source = a.count.unwrap_or(0);
        // What the source lists, minus what the planner legitimately skips, is what must exist.
        let unexplained = source - skipped_n - c.imported;
        entry_counts.push(json!({
            "account_id": local, "name": name,
            "source": source, "skipped": skipped, "local": c.imported,
            "local_added": c.added, "unexplained": unexplained,
            "ok": unexplained == 0 && c.added == 0,
        }));
    }

    counts["entries"]["not_fetched"] = not_fetched.into();
    let gone = sqlx::query_scalar!(
        "SELECT s.source_id FROM source_ref s JOIN entry e ON e.id = s.local_id
         WHERE s.owner_id = pw_uid() AND s.kind = 'entry'"
    )
    .fetch_all(&mut *tx)
    .await?
    .iter()
    .filter(|id| !seen.entry_cat.contains_key(*id))
    .count() as i64;
    counts["entries"]["gone_at_source"] = gone.into();

    let mut src_cells: BTreeMap<Cell, Decimal> = BTreeMap::new();
    for (month, rows) in &sums {
        for r in rows {
            // Reconciliations are adjustments here, outside expense/income reports by spec (the
            // source itself reports their cells as 0); transfers are not category spending.
            let cat = match r.category.as_str() {
                "transfer" | "reconciliation" => continue,
                c => c,
            };
            for (side, s) in [("expense", &r.expenses), ("income", &r.incomes)] {
                if let Some(v) = s.as_ref().and_then(|s| exact(&s.sum)) {
                    *src_cells
                        .entry((month.clone(), cat.to_owned(), side))
                        .or_default() += v;
                }
            }
        }
    }

    // Source sums are positive for both sides; expenses are stored negative. Each imported entry
    // is attributed to the source category it came from.
    let rows = sqlx::query!(
        r#"SELECT s.source_id, to_char(e.occurred_at AT TIME ZONE $1, 'YYYY-MM') AS "month!",
                  (e.kind = 'income') AS "income!",
                  -- The source rounds each converted entry to cents before summing.
                  round(pw_convert(e.amount, e.currency, $2, e.occurred_at, e.fx_override), 2) AS "c!"
           FROM entry e
           JOIN account a ON a.id = e.account_id AND a.owner_id = pw_uid()
           JOIN source_ref s ON s.local_id = e.id AND s.kind = 'entry' AND s.owner_id = pw_uid()
           WHERE e.kind IN ('expense', 'income')"#,
        seen.tz,
        seen.main
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    let checked: BTreeSet<&String> = sums.iter().map(|(m, _)| m).collect();
    let mut local_cells: BTreeMap<Cell, Decimal> = BTreeMap::new();
    for r in rows {
        if !checked.contains(&r.month) {
            continue;
        }
        let cat = seen
            .entry_cat
            .get(&r.source_id)
            .cloned()
            .flatten()
            .unwrap_or_default();
        let side = if r.income { "income" } else { "expense" };
        *local_cells.entry((r.month, cat, side)).or_default() += if r.income { r.c } else { -r.c };
    }

    let cat_name = |id: &str| {
        categories
            .iter()
            .find(|c| c.id == id)
            .map(|c| display_name(&c.name, c.name_override.as_deref()))
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| "uncategorised".to_owned())
    };
    let mut mismatches = Vec::new();
    let mut mismatch_total = 0;
    let keys: BTreeSet<&Cell> = src_cells.keys().chain(local_cells.keys()).collect();
    for k in keys {
        let s = src_cells.get(k).copied().unwrap_or_default();
        let l = local_cells.get(k).copied().unwrap_or_default();
        if s.round_dp(2) == l.round_dp(2) {
            continue;
        }
        mismatch_total += 1;
        if mismatches.len() < MAX_MISMATCHES {
            let (month, cat, side) = k;
            mismatches.push(json!({
                "month": month,
                "category_id": maps.categories.get(cat).map(|v| v.0),
                "name": cat_name(cat), "kind": side,
                "source": fmt(s), "local": fmt(l),
            }));
        }
    }

    let skipped: BTreeMap<&str, i64> = counts["entries"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(k, _)| {
            !matches!(
                k.as_str(),
                "created"
                    | "updated"
                    | "unchanged"
                    | "skipped_deleted"
                    | "skipped_split"
                    | "truncated"
                    | "unpaired"
                    | "gone_at_source"
                    | "not_fetched"
            )
        })
        .filter_map(|(k, v)| Some((k.as_str(), v.as_i64()?)))
        .collect();

    // An entry of an account the source never listed cannot be attributed to any row above.
    let unknown_account = counts["entries"]["unknown_account"].as_i64().unwrap_or(0);
    let ok = balances
        .iter()
        .chain(&entry_counts)
        .all(|r| r["ok"] == true)
        && mismatch_total == 0
        && not_fetched == 0
        // Entries exist at the source yet no month was compared: nothing was verified.
        && !(sums.is_empty() && accounts.iter().any(|a| a.count.unwrap_or(0) > 0))
        && unknown_account == 0;
    tracing::info!(
        balance_mismatches = balances.iter().filter(|r| r["ok"] == false).count(),
        count_mismatches = entry_counts.iter().filter(|r| r["ok"] == false).count(),
        month_mismatches = mismatch_total,
        "import report built"
    );
    Ok(json!({
        "main": seen.main, "balances": balances, "entry_counts": entry_counts,
        "months": {"checked": sums.len(), "mismatches": mismatches, "mismatches_total": mismatch_total},
        "skipped": skipped,
        "unpaired": counts["entries"]["unpaired"],
        "gone_at_source": gone, "not_fetched": not_fetched,
        "ok": ok,
    }))
}
