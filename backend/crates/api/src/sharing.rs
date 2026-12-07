//! How shared entries look to a viewer: the viewer's own categories and tags by
//! case-insensitive name, else their built-in "Shared" category; unmatched tags hidden;
//! a transfer whose other side the viewer can't see becomes an expense or income.

use crate::error::AppError;
use rust_decimal::Decimal;
use std::collections::HashMap;
use time::{Date, OffsetDateTime};
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct ViewCategory {
    pub id: Uuid,
    pub name: String,
    pub system: bool,
    /// Set when the viewer had no matching category: the owner's name for it.
    pub original: Option<String>,
    /// Owner's display name (else email local part), for the "Shared" label.
    pub owner: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ViewTag {
    pub id: Uuid,
    pub name: String,
}

#[derive(Debug, Clone, serde::Serialize, utoipa::ToSchema)]
pub struct RuleProjection {
    pub freq: crate::recurrence::Freq,
    pub variable: bool,
}

#[derive(Debug, Clone)]
pub struct ViewEntry {
    pub id: Uuid,
    pub account_id: Uuid,
    pub kind: String,
    pub amount: Decimal,
    pub currency: String,
    pub occurred_at: OffsetDateTime,
    pub time_known: bool,
    pub description: String,
    pub review_state: String,
    pub latitude: Option<Decimal>,
    pub longitude: Option<Decimal>,
    pub accuracy_m: Option<f32>,
    pub fx_override: Option<Decimal>,
    /// Only the creator's own reminder is shown.
    pub remind_at: Option<OffsetDateTime>,
    /// `amount` in the viewer's default currency (`money::convert`), None without a rate.
    pub amount_main: Option<Decimal>,
    pub main_currency: String,
    /// The other leg, only when the viewer can see it.
    pub transfer_pair_id: Option<Uuid>,
    pub split_parent_id: Option<Uuid>,
    pub is_split_parent: bool,
    pub created_by_me: bool,
    pub shared: bool,
    pub one_sided_transfer: bool,
    /// A transfer whose other leg is in an account the request excludes (a switched-off savings
    /// envelope): counted as an expense or income by its sign, like a one-sided one.
    pub pair_excluded: bool,
    pub category: Option<ViewCategory>,
    pub tags: Vec<ViewTag>,
    /// `mcp:<token name>` for entries an agent wrote.
    pub source: Option<String>,
    /// A bank-mail purchase in another currency than the account's: what the mail charged.
    pub original: Option<(Decimal, String)>,
    pub installment: Option<ViewInstallment>,
    /// The recurring rule whose occurrence this entry is, and that occurrence's date.
    pub rule: Option<(Uuid, Date)>,
    pub projection: Option<RuleProjection>,
}

impl ViewEntry {
    pub(crate) fn is_planned(&self, now: OffsetDateTime) -> bool {
        self.projection.is_some() || self.occurred_at > now
    }

    pub(crate) fn is_income_or_expense(&self) -> bool {
        matches!(self.kind.as_str(), "expense" | "income")
    }
}

/// Where an entry sits in its installment plan; `remaining_after` is computed from the plan's entries.
#[derive(Debug, Clone)]
pub struct ViewInstallment {
    pub plan_id: Uuid,
    pub no: i32,
    pub n: i32,
    pub total: Decimal,
    pub remaining_after: Decimal,
    /// Cuotas paid so far: `no` for a cuota, the count of cuotas kept for the early-payoff entry.
    pub paid: i32,
}

/// Which visible entries to return; every bound is optional.
#[derive(Debug, Clone, Default)]
pub struct Filter {
    pub from: Option<OffsetDateTime>,
    pub to: Option<OffsetDateTime>,
    pub account: Option<Uuid>,
    pub ids: Option<Vec<Uuid>>,
    /// Entries of these accounts are left out.
    pub exclude: Option<Vec<Uuid>>,
}

/// Entries visible to `pw_uid()` with `from <= occurred_at < to`. `tx` must come from
/// `db::as_user`.
pub async fn entries_for(
    tx: &mut sqlx::PgConnection,
    from: OffsetDateTime,
    to: OffsetDateTime,
) -> Result<Vec<ViewEntry>, AppError> {
    let f = Filter {
        from: Some(from),
        to: Some(to),
        ..Filter::default()
    };
    entries_where(tx, &f).await
}

/// Entries visible to `pw_uid()` matching `f`, ordered by time. `tx` must come from `db::as_user`.
pub async fn entries_where(
    tx: &mut sqlx::PgConnection,
    f: &Filter,
) -> Result<Vec<ViewEntry>, AppError> {
    // oc: the entry's own category; mc: the viewer's same-kind, same-name (case-insensitive)
    // category for a shared entry, matched on the editor's name (foreign_category) when the
    // owner had no match; sc: the viewer's built-in Shared for the shown kind.
    let rows = sqlx::query!(
        r#"
        SELECT e.id, e.account_id, e.kind, e.amount, e.currency, e.occurred_at, e.time_known,
               e.description, e.review_state, e.source, e.original_amount, e.original_currency, e.rule_id, e.occurrence_date, e.latitude, e.longitude, e.accuracy_m, e.fx_override,
               CASE WHEN e.created_by IS NOT DISTINCT FROM pw_uid() THEN e.remind_at END AS "remind_at?",
               e.split_parent_id, p.id AS "pair_id?", e.foreign_category,
               e.created_by IS NOT DISTINCT FROM pw_uid() AS "by_me!",
               a.owner_id = pw_uid() AS "own!",
               (e.kind = 'transfer' AND p.id IS NULL) AS "one_sided!",
               COALESCE(e.kind = 'transfer' AND p.account_id = ANY($5), false) AS "pair_excluded!",
               oc.id AS "oc_id?", oc.name AS "oc_name?", oc.is_system AS "oc_system?",
               mc.id AS "mc_id?", mc.name AS "mc_name?",
               sc.id AS "sc_id?",
               COALESCE(NULLIF(u.display_name, ''), split_part(u.email, '@', 1)) AS "owner_name!",
               COALESCE(NULLIF(cu.display_name, ''), split_part(cu.email, '@', 1)) AS "creator_name?",
               me.main_currency AS "main_currency!",
               ip.id AS "ip_id?", e.installment_no AS "ip_no?", ip.n AS "ip_n?", ip.total AS "ip_total?",
               -- the early-payoff entry (no 0) settles the plan; a cuota owes what the cuotas up to it have not paid
               CASE WHEN e.installment_no = 0 THEN 0 ELSE ip.total - COALESCE((
                   SELECT sum(-x.amount) FROM entry x
                   WHERE x.installment_plan_id = ip.id AND x.installment_no BETWEEN 1 AND e.installment_no), 0)
               END AS "ip_left?",
               CASE WHEN e.installment_no = 0 THEN (SELECT count(*) FROM entry x
                   WHERE x.installment_plan_id = ip.id AND x.installment_no >= 1)
                    ELSE e.installment_no END AS "ip_paid?"
        FROM entry e
        JOIN app_user me ON me.id = pw_uid()
        JOIN account a ON a.id = e.account_id
        JOIN app_user u ON u.id = a.owner_id
        LEFT JOIN app_user cu ON cu.id = e.created_by
        LEFT JOIN entry p ON p.id = e.transfer_pair_id
        LEFT JOIN installment_plan ip ON ip.id = e.installment_plan_id
        LEFT JOIN category oc ON oc.id = e.category_id
        LEFT JOIN category mc ON a.owner_id <> pw_uid() AND mc.owner_id = pw_uid()
             AND NOT mc.is_system AND mc.kind = oc.kind
             AND lower(mc.name) = lower(CASE WHEN oc.is_system THEN e.foreign_category ELSE oc.name END)
        LEFT JOIN category sc ON sc.owner_id = pw_uid() AND sc.is_system
             AND sc.kind = CASE WHEN e.kind IN ('expense', 'income') THEN e.kind
                                WHEN e.amount < 0 THEN 'expense' ELSE 'income' END
        WHERE ($1::timestamptz IS NULL OR e.occurred_at >= $1)
          AND ($2::timestamptz IS NULL OR e.occurred_at < $2)
          AND ($3::uuid IS NULL OR e.account_id = $3)
          AND ($4::uuid[] IS NULL OR e.id = ANY($4))
          AND ($5::uuid[] IS NULL OR NOT e.account_id = ANY($5))
        ORDER BY e.occurred_at, e.id
        "#,
        f.from,
        f.to,
        f.account,
        f.ids.as_deref(),
        f.exclude.as_deref()
    )
    .fetch_all(&mut *tx)
    .await?;

    // Rates loaded once, converted in Rust: pw_convert per row cost ~25 ms per month (bench).
    let need = rows
        .iter()
        .filter(|r| r.currency != r.main_currency && r.fx_override.is_none())
        .map(|r| cr_date(r.occurred_at));
    let rates = match need.clone().min().zip(need.max()) {
        Some((lo, hi)) => load_rates(tx, lo, hi).await?,
        None => Rates::new(),
    };

    let ids: Vec<Uuid> = rows.iter().map(|r| r.id).collect();
    let tag_rows = sqlx::query!(
        r#"
        SELECT et.entry_id AS "entry_id!", t.id AS "id!", t.name AS "name!", t.owner_id = pw_uid() AS "own!",
               -- scalar subqueries, not a LEFT JOIN: sqlx's nullability for joined columns flipped between describes
               (SELECT mt.id FROM tag mt WHERE t.owner_id <> pw_uid() AND mt.owner_id = pw_uid()
                  AND lower(mt.name) = lower(t.name) ORDER BY mt.id LIMIT 1) AS "mt_id?",
               (SELECT mt.name FROM tag mt WHERE t.owner_id <> pw_uid() AND mt.owner_id = pw_uid()
                  AND lower(mt.name) = lower(t.name) ORDER BY mt.id LIMIT 1) AS "mt_name?"
        FROM entry_tag et
        JOIN tag t ON t.id = et.tag_id
        WHERE et.entry_id = ANY($1)
        ORDER BY lower(t.name)
        "#,
        &ids
    )
    .fetch_all(&mut *tx)
    .await?;
    // Split parents among them, as its own index probe: inline (EXISTS per row) the planner
    // seq-scanned every entry under per-row RLS, ~500 ms per month at 50k entries.
    let parents: std::collections::HashSet<Uuid> = sqlx::query_scalar!(
        r#"SELECT DISTINCT split_parent_id AS "id!" FROM entry WHERE split_parent_id = ANY($1)"#,
        &ids
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .collect();
    let mut tags: HashMap<Uuid, Vec<ViewTag>> = HashMap::new();
    for t in tag_rows {
        let mapped = if t.own {
            Some((t.id, t.name))
        } else {
            t.mt_id.zip(t.mt_name)
        };
        if let Some((id, name)) = mapped {
            tags.entry(t.entry_id)
                .or_default()
                .push(ViewTag { id, name });
        }
    }

    Ok(rows
        .into_iter()
        .map(|r| {
            // Whoever sees one side only (owner included) gets an expense or income.
            let one_sided = r.one_sided;
            let kind = match (one_sided, r.amount.is_sign_negative()) {
                (true, true) => "expense".to_string(),
                (true, false) => "income".to_string(),
                (false, _) => r.kind,
            };
            let oc_system = r.oc_system.unwrap_or(false);
            // An editor's category the owner had no match for: stored under the owner's Shared,
            // labelled with the editor's name for it and the editor (never the viewer themself).
            let foreign = r.foreign_category.filter(|_| oc_system);
            let label_owner = if foreign.is_some() {
                r.creator_name.filter(|_| !r.by_me)
            } else {
                (!r.own).then(|| r.owner_name.clone())
            };
            // Own entries keep their category; shared ones map by name, else the viewer's
            // Shared, carrying the owner's name for the label "<original> · <owner>" (never
            // the viewer's own name).
            let shared = |id, original| ViewCategory {
                id,
                name: "Shared".into(),
                system: true,
                original,
                owner: label_owner.clone(),
            };
            let category = if one_sided {
                r.sc_id.map(|id| ViewCategory {
                    owner: (!r.own).then(|| r.owner_name.clone()),
                    ..shared(id, None)
                })
            } else if r.own {
                r.oc_id.map(|id| match &foreign {
                    Some(_) => shared(id, foreign.clone()),
                    None => ViewCategory {
                        id,
                        name: r.oc_name.clone().unwrap_or_default(),
                        system: oc_system,
                        original: None,
                        owner: None,
                    },
                })
            } else if let (Some(id), Some(name)) = (r.mc_id, r.mc_name.clone()) {
                Some(ViewCategory {
                    id,
                    name,
                    system: false,
                    original: None,
                    owner: None,
                })
            } else if oc_system && foreign.is_none() {
                // The owner's Shared shows as the viewer's own Shared.
                r.sc_id.map(|id| shared(id, None))
            } else if r.oc_name.is_some() {
                r.sc_id
                    .map(|id| shared(id, foreign.clone().or(r.oc_name.clone())))
            } else {
                None
            };
            let amount_main = crate::money::convert(
                r.amount,
                &r.currency,
                &r.main_currency,
                r.fx_override,
                rate_on(&rates, &r.currency, &r.main_currency, r.occurred_at),
            );
            ViewEntry {
                id: r.id,
                account_id: r.account_id,
                kind,
                amount: r.amount,
                currency: r.currency,
                occurred_at: r.occurred_at,
                time_known: r.time_known,
                description: r.description,
                review_state: r.review_state,
                latitude: r.latitude,
                longitude: r.longitude,
                accuracy_m: r.accuracy_m,
                fx_override: r.fx_override,
                remind_at: r.remind_at,
                amount_main,
                main_currency: r.main_currency,
                transfer_pair_id: r.pair_id,
                split_parent_id: r.split_parent_id,
                is_split_parent: parents.contains(&r.id),
                created_by_me: r.by_me,
                shared: !r.own,
                one_sided_transfer: one_sided,
                pair_excluded: r.pair_excluded,
                source: r.source,
                original: r.original_amount.zip(r.original_currency),
                rule: r.rule_id.zip(r.occurrence_date),
                projection: None,
                installment: r
                    .ip_id
                    .zip(r.ip_no)
                    .zip(r.ip_n)
                    .zip(r.ip_total)
                    .zip(r.ip_left)
                    .zip(r.ip_paid)
                    .map(|(((((plan_id, no), n), total), remaining_after), paid)| {
                        ViewInstallment {
                            plan_id,
                            no,
                            n,
                            total,
                            remaining_after,
                            paid: paid as i32,
                        }
                    }),
                category,
                tags: tags.remove(&r.id).unwrap_or_default(),
            }
        })
        .collect())
}

/// Per foreign currency (USD, EUR): `(day, max(buy, sell), min(buy, sell))` ascending, covering
/// Costa Rica dates `from..=to`: the latest day on or before `from` and every day after it up to `to`.
pub(crate) type Rates = std::collections::HashMap<String, Vec<(Date, Decimal, Decimal)>>;

pub(crate) async fn load_rates(
    tx: &mut sqlx::PgConnection,
    from: Date,
    to: Date,
) -> Result<Rates, AppError> {
    load_rates_for(tx, from, to, &["USD", "EUR"]).await
}

/// `load_rates` for other bases too (the BCCR reference currencies).
pub(crate) async fn load_rates_for(
    tx: &mut sqlx::PgConnection,
    from: Date,
    to: Date,
    bases: &[&str],
) -> Result<Rates, AppError> {
    let mut rates = Rates::new();
    for r in sqlx::query!(
        r#"
        SELECT f.base, f.day, greatest(f.buy, f.sell) AS "hi!", least(f.buy, f.sell) AS "lo!" FROM fx_rate f
        WHERE f.base = ANY($3) AND f.quote = 'CRC' AND f.day <= $2
          AND f.day >= coalesce((SELECT max(g.day) FROM fx_rate g
                                 WHERE g.base = f.base AND g.quote = 'CRC' AND g.day <= $1), $1)
        ORDER BY f.day
        "#,
        from,
        to,
        bases as &[&str]
    )
    .fetch_all(&mut *tx)
    .await?
    {
        rates.entry(r.base).or_default().push((r.day, r.hi, r.lo));
    }
    Ok(rates)
}

/// The newest rate, for the non-CRC side of `cur`→`target`.
pub(crate) fn latest_rate(rates: &Rates, cur: &str, target: &str) -> Option<(Decimal, Decimal)> {
    let r = rates.get(if cur == "CRC" { target } else { cur })?.last()?;
    Some((r.1, r.2))
}

/// The rate of the latest day on or before the Costa Rica date of `at`, for the non-CRC side
/// of `cur`→`target` (a pair without CRC finds none).
pub(crate) fn rate_on(
    rates: &Rates,
    cur: &str,
    target: &str,
    at: OffsetDateTime,
) -> Option<(Decimal, Decimal)> {
    let (_, hi, lo) = rate_at(rates, if cur == "CRC" { target } else { cur }, cr_date(at))?;
    Some((hi, lo))
}

/// The row of `base` for the latest day on or before `d`.
pub(crate) fn rate_at(rates: &Rates, base: &str, d: Date) -> Option<(Date, Decimal, Decimal)> {
    let rates = rates.get(base)?;
    let i = rates.partition_point(|r| r.0 <= d).checked_sub(1)?;
    rates.get(i).copied()
}

/// Rates are published per Costa Rica date (pw_convert does the same).
pub(crate) fn cr_date(at: OffsetDateTime) -> Date {
    crate::tz::local_date(at, &crate::tz::Tz::parse(crate::tz::DEFAULT_TZ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{db::as_user, testutil};

    use sqlx::PgPool;

    fn range() -> (OffsetDateTime, OffsetDateTime) {
        (
            time::macros::datetime!(2026-10-01 00:00 UTC),
            time::macros::datetime!(2026-11-01 00:00 UTC),
        )
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn owner_sees_own_category_and_tags(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
        let (a, b) = range();
        let v = entries_for(&mut tx, a, b).await.unwrap();
        assert_eq!(v.len(), 1);
        let c = v[0].category.as_ref().unwrap();
        assert_eq!(
            (c.id, c.name.as_str(), c.original.as_deref()),
            (fx.own_cat, "Comida", None)
        );
        assert_eq!(
            v[0].tags
                .iter()
                .map(|t| t.name.as_str())
                .collect::<Vec<_>>(),
            ["super"]
        );
        assert!(!v[0].shared && !v[0].one_sided_transfer);
        assert_eq!(v[0].amount.to_string(), "-1000.0000");
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn category_match_is_case_insensitive_not_accent_insensitive(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let mut tx = as_user(&st.pool, fx.viewer).await.unwrap();
        let mine = sqlx::query_scalar!(
            "INSERT INTO category (owner_id, name, kind) VALUES ($1, 'comida', 'expense') RETURNING id",
            fx.viewer
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        let (a, b) = range();
        let v = entries_for(&mut tx, a, b).await.unwrap();
        let c = v[0].category.as_ref().unwrap();
        assert_eq!(
            (c.id, c.name.as_str(), c.original.as_deref()),
            (mine, "comida", None)
        );
        assert!(v[0].shared);
        tx.rollback().await.unwrap();

        // Owner renames to "Café"; viewer has "Cafe" => no match, falls back to Shared.
        let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
        sqlx::query!(
            "UPDATE category SET name = 'Café' WHERE id = $1",
            fx.own_cat
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let mut tx = as_user(&st.pool, fx.viewer).await.unwrap();
        sqlx::query!(
            "INSERT INTO category (owner_id, name, kind) VALUES ($1, 'Cafe', 'expense')",
            fx.viewer
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        let v = entries_for(&mut tx, a, b).await.unwrap();
        let c = v[0].category.as_ref().unwrap();
        assert!(c.system && c.name == "Shared");
        assert_eq!(
            (c.original.as_deref(), c.owner.as_deref()),
            (Some("Café"), Some("owner"))
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn owner_display_name_wins_over_email(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        sqlx::query!(
            "UPDATE app_user SET display_name = 'Ana' WHERE id = $1",
            fx.owner
        )
        .execute(&st.pool)
        .await
        .unwrap();
        let mut tx = as_user(&st.pool, fx.viewer).await.unwrap();
        let (a, b) = range();
        let v = entries_for(&mut tx, a, b).await.unwrap();
        assert_eq!(
            v[0].category.as_ref().unwrap().owner.as_deref(),
            Some("Ana")
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn unmatched_tags_hidden_matched_tags_mapped(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let mut tx = as_user(&st.pool, fx.viewer).await.unwrap();
        let (a, b) = range();
        let v = entries_for(&mut tx, a, b).await.unwrap();
        assert_eq!(v.len(), 1);
        assert!(v[0].tags.is_empty());
        let mine = sqlx::query_scalar!(
            "INSERT INTO tag (owner_id, name) VALUES ($1, 'Super') RETURNING id",
            fx.viewer
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        let v = entries_for(&mut tx, a, b).await.unwrap();
        assert_eq!(
            v[0].tags
                .iter()
                .map(|t| (t.id, t.name.as_str()))
                .collect::<Vec<_>>(),
            [(mine, "Super")]
        );
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn one_sided_transfer_is_expense_or_income(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        // owner moves 500 from shared "Casa" to private "Ahorro"; insert, insert, then link
        // the first side (the pair trigger needs the other side to exist).
        let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
        let private = sqlx::query_scalar!(
            "INSERT INTO account (owner_id, name, currency) VALUES ($1, 'Ahorro', 'CRC') RETURNING id",
            fx.owner
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        let out = sqlx::query_scalar!(
            "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, created_by)
             VALUES ($1, 'transfer', -500, 'CRC', '2026-10-16T12:00:00Z', $2) RETURNING id",
            fx.acc,
            fx.owner
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        let inn = sqlx::query_scalar!(
            "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, transfer_pair_id, created_by)
             VALUES ($1, 'transfer', 500, 'CRC', '2026-10-16T12:00:00Z', $2, $3) RETURNING id",
            private,
            out,
            fx.owner
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        sqlx::query!(
            "UPDATE entry SET transfer_pair_id = $2 WHERE id = $1",
            out,
            inn
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let (a, b) = range();

        let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
        let v = entries_for(&mut tx, a, b).await.unwrap();
        assert_eq!(v.iter().filter(|e| e.kind == "transfer").count(), 2);
        assert!(v.iter().all(|e| !e.one_sided_transfer));
        tx.rollback().await.unwrap();

        let mut tx = as_user(&st.pool, fx.viewer).await.unwrap();
        let v = entries_for(&mut tx, a, b).await.unwrap();
        let t = v.iter().find(|e| e.id == out).unwrap();
        assert_eq!((t.kind.as_str(), t.one_sided_transfer), ("expense", true));
        let c = t.category.as_ref().unwrap();
        assert!(c.system && c.owner.as_deref() == Some("owner"));
        assert!(v.iter().all(|e| e.id != inn), "private side must not leak");
        tx.rollback().await.unwrap();

        // The other direction: the visible side receives, so it reads as income.
        let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
        sqlx::query!(
            "UPDATE entry SET transfer_pair_id = NULL WHERE id IN ($1, $2)",
            out,
            inn
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query!("UPDATE entry SET amount = 500 WHERE id = $1", out)
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let mut tx = as_user(&st.pool, fx.viewer).await.unwrap();
        let v = entries_for(&mut tx, a, b).await.unwrap();
        let t = v.iter().find(|e| e.id == out).unwrap();
        assert_eq!((t.kind.as_str(), t.one_sided_transfer), ("income", true));
        assert!(t.category.as_ref().unwrap().system);
        tx.rollback().await.unwrap();

        // The owner too: the editor pairs a transfer in the owner's account with one in the
        // editor's private account. The owner sees an expense in their own Shared, unlabelled.
        let mut tx = as_user(&st.pool, fx.editor).await.unwrap();
        let theirs = sqlx::query_scalar!(
            "INSERT INTO account (owner_id, name, currency) VALUES ($1, 'Mía', 'CRC') RETURNING id",
            fx.editor
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        let o2 = sqlx::query_scalar!(
            "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, created_by)
             VALUES ($1, 'transfer', -300, 'CRC', '2026-10-16T13:00:00Z', $2) RETURNING id",
            fx.acc,
            fx.editor
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        let i2 = sqlx::query_scalar!(
            "INSERT INTO entry (account_id, kind, amount, currency, occurred_at, transfer_pair_id, created_by)
             VALUES ($1, 'transfer', 300, 'CRC', '2026-10-16T13:00:00Z', $2, $3) RETURNING id",
            theirs,
            o2,
            fx.editor
        )
        .fetch_one(&mut *tx)
        .await
        .unwrap();
        sqlx::query!(
            "UPDATE entry SET transfer_pair_id = $2 WHERE id = $1",
            o2,
            i2
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
        let v = entries_for(&mut tx, a, b).await.unwrap();
        let t = v.iter().find(|e| e.id == o2).unwrap();
        assert_eq!(
            (t.kind.as_str(), t.one_sided_transfer, t.shared),
            ("expense", true, false)
        );
        let c = t.category.as_ref().unwrap();
        assert!(c.system && c.owner.is_none() && c.original.is_none());
        assert!(v.iter().all(|e| e.id != i2));
    }

    #[sqlx::test(migrations = false)]
    async fn db_locale_folds_accented_capitals(pool: PgPool) {
        // Name matching relies on lower('Ñ') = 'ñ', which a C-locale cluster breaks.
        let ok = sqlx::query_scalar!(r#"SELECT lower('ÑANDÚ') = 'ñandú' AS "ok!""#)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(ok);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn range_is_half_open(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let mut tx = as_user(&st.pool, fx.owner).await.unwrap();
        let at = time::macros::datetime!(2026-10-15 18:00 UTC);
        let sec = time::Duration::seconds(1);
        assert_eq!(entries_for(&mut tx, at, at + sec).await.unwrap().len(), 1);
        assert_eq!(entries_for(&mut tx, at - sec, at).await.unwrap().len(), 0);
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn stranger_gets_nothing(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let mut tx = as_user(&st.pool, fx.stranger).await.unwrap();
        let (a, b) = range();
        assert!(entries_for(&mut tx, a, b).await.unwrap().is_empty());
    }
}
