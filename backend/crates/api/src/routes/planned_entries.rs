//! Period reads with optional future entries and recurring-rule previews.

use super::planning::occurrences_in_range;
use crate::{
    error::AppError,
    money::{self, Kind},
    sharing::{self, Filter, RuleProjection, ViewCategory, ViewEntry, ViewTag},
};
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use std::collections::HashMap;
use time::{Date, OffsetDateTime};
use uuid::Uuid;

/// Use an RLS snapshot transaction so a rule and the entries that fulfill it are read together.
pub(super) async fn load(
    tx: &mut PgConnection,
    filter: &Filter,
    now: OffsetDateTime,
    include_planned: Option<bool>,
) -> Result<Vec<ViewEntry>, AppError> {
    let mut entries = sharing::entries_where(tx, filter).await?;
    match include_planned {
        Some(true) => {
            if let (Some(from), Some(to), None) = (filter.from, filter.to, &filter.ids) {
                entries.extend(projections(tx, filter, from, to).await?);
                entries.sort_by_key(|e| (e.occurred_at, e.id));
            }
        }
        Some(false) => entries.retain(|e| !e.is_income_or_expense() || !e.is_planned(now)),
        None => {}
    }
    Ok(entries)
}

fn preview_id(rule: Uuid, day: Date) -> Uuid {
    // Stable across requests for pagination; use custom UUID version 8 for virtual rows.
    let mut digest = Sha256::new();
    digest.update(rule.as_bytes());
    digest.update(day.to_julian_day().to_be_bytes());
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&digest.finalize()[..16]);
    uuid::Builder::from_custom_bytes(bytes).into_uuid()
}

async fn projections(
    tx: &mut PgConnection,
    filter: &Filter,
    from: OffsetDateTime,
    to: OffsetDateTime,
) -> Result<Vec<ViewEntry>, AppError> {
    let occurrences: Vec<_> =
        occurrences_in_range(tx, filter.exclude.as_deref(), filter.account, from, to)
            .await?
            .into_iter()
            .filter_map(|o| {
                let kind = match o.kind.as_str() {
                    "expense" => Kind::Expense,
                    "income" => Kind::Income,
                    _ => return None,
                };
                Some((o, kind))
            })
            .collect();
    if occurrences.is_empty() {
        return Ok(Vec::new());
    }
    let mut ids: Vec<_> = occurrences.iter().map(|(o, _)| o.rule_id).collect();
    ids.sort_unstable();
    ids.dedup();
    // ORDER BY (a text cast no index provides) keeps a Sort at the plan root: sqlx infers
    // nullability from the plan, and a Left Join at the root would make `.sqlx` depend on join order.
    let metadata: HashMap<_, _> = sqlx::query!(
        r#"SELECT r.id, a.owner_id = pw_uid() AS "own!",
                  r.created_by IS NOT DISTINCT FROM pw_uid() AS "by_me!",
                  COALESCE(NULLIF(u.display_name, ''), split_part(u.email, '@', 1)) AS "owner!",
                  me.main_currency, r.category_id, oc.name AS "original?", oc.is_system AS "system?",
                  mc.id AS "match_id?", mc.name AS "match_name?", sc.id AS "shared_id?"
           FROM recurrence_rule r
           JOIN account a ON a.id = r.account_id
           JOIN app_user u ON u.id = a.owner_id
           JOIN app_user me ON me.id = pw_uid()
           LEFT JOIN category oc ON oc.id = r.category_id
           LEFT JOIN category mc ON a.owner_id <> pw_uid() AND mc.owner_id = pw_uid()
                AND NOT mc.is_system AND mc.kind = r.kind AND lower(mc.name) = lower(oc.name)
                AND NOT oc.is_system
           LEFT JOIN category sc ON sc.owner_id = pw_uid() AND sc.is_system AND sc.kind = r.kind
           WHERE r.id = ANY($1)
           ORDER BY r.id::text"#,
        &ids
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(|r| (r.id, r))
    .collect();
    let mut tags: HashMap<Uuid, Vec<ViewTag>> = HashMap::new();
    for tag in sqlx::query!(
        r#"SELECT DISTINCT r.id AS rule_id, COALESCE(mt.id, t.id) AS "id!",
                  COALESCE(mt.name, t.name) AS "name!"
           FROM recurrence_rule r
           JOIN tag t ON t.id = ANY(r.tag_ids)
           LEFT JOIN tag mt ON t.owner_id <> pw_uid() AND mt.owner_id = pw_uid()
                AND lower(mt.name) = lower(t.name)
           WHERE r.id = ANY($1) AND (t.owner_id = pw_uid() OR mt.id IS NOT NULL)
           ORDER BY 3"#,
        &ids
    )
    .fetch_all(&mut *tx)
    .await?
    {
        tags.entry(tag.rule_id).or_default().push(ViewTag {
            id: tag.id,
            name: tag.name,
        });
    }
    let dates = || {
        occurrences.iter().filter_map(|(o, _)| {
            let meta = metadata.get(&o.rule_id)?;
            (meta.main_currency != o.currency).then(|| sharing::cr_date(o.scheduled_at))
        })
    };
    let rates = match dates().min().zip(dates().max()) {
        Some((lo, hi)) => sharing::load_rates(tx, lo, hi).await?,
        None => Default::default(),
    };
    Ok(occurrences
        .into_iter()
        .filter_map(|(o, kind)| {
            let at = o.scheduled_at;
            let meta = metadata.get(&o.rule_id)?;
            let category = match (meta.own, meta.category_id) {
                (_, None) => None,
                (true, Some(id)) => Some(ViewCategory {
                    id,
                    name: meta.original.clone().unwrap_or_default(),
                    system: meta.system.unwrap_or(false),
                    original: None,
                    owner: None,
                }),
                (false, Some(_)) => match meta.match_id.zip(meta.match_name.as_deref()) {
                    Some((id, name)) => Some(ViewCategory {
                        id,
                        name: name.into(),
                        system: false,
                        original: None,
                        owner: None,
                    }),
                    None => meta.shared_id.map(|id| ViewCategory {
                        id,
                        name: "Shared".into(),
                        system: true,
                        original: meta
                            .original
                            .clone()
                            .filter(|_| !meta.system.unwrap_or(false)),
                        owner: Some(meta.owner.clone()),
                    }),
                },
            };
            let amount = money::signed(kind, o.amount);
            let amount_main = money::convert(
                amount,
                &o.currency,
                &meta.main_currency,
                None,
                sharing::rate_on(&rates, &o.currency, &meta.main_currency, at),
            );
            Some(ViewEntry {
                id: preview_id(o.rule_id, o.day),
                account_id: o.account_id,
                kind: o.kind,
                amount,
                currency: o.currency,
                occurred_at: at,
                time_known: false,
                description: o.description,
                review_state: "none".into(),
                latitude: None,
                longitude: None,
                accuracy_m: None,
                fx_override: None,
                remind_at: None,
                amount_main,
                main_currency: meta.main_currency.clone(),
                transfer_pair_id: None,
                split_parent_id: None,
                is_split_parent: false,
                created_by_me: meta.by_me,
                shared: !meta.own,
                one_sided_transfer: false,
                pair_excluded: false,
                category,
                tags: tags.get(&o.rule_id).cloned().unwrap_or_default(),
                source: None,
                original: None,
                installment: None,
                rule: Some((o.rule_id, o.day)),
                projection: Some(RuleProjection {
                    freq: o.freq,
                    variable: o.variable,
                }),
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        state::local_date,
        testutil::{self, Auth},
    };
    use axum::{Router, http::Method};
    use serde_json::{Value, json};
    use sqlx::PgPool;

    async fn request(
        app: &Router,
        auth: &Auth,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Value {
        let (status, json) = testutil::call_as(app.clone(), method, path, auth, body).await;
        assert!(status.is_success(), "{path}: {status} {json}");
        json
    }

    async fn login(app: &Router, email: &str) -> Auth {
        Auth::Cookie(testutil::login(app.clone(), email, testutil::PW).await)
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn plans_match_the_period_and_feed_view_totals_and_exports(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st, "/nonexistent");
        let owner = login(&app, "owner@x.io").await;
        let viewer = login(&app, "viewer@x.io").await;
        let stranger = login(&app, "stranger@x.io").await;
        request(
            &app,
            &owner,
            Method::PATCH,
            "/api/me",
            Some(json!({"month_start_day": 15})),
        )
        .await;

        let today = local_date(OffsetDateTime::now_utc(), "America/Costa_Rica");
        let label = crate::tz::add_months(crate::period::label_of(today, 15), 2).unwrap();
        let month = crate::dates::fmt_ym(label);
        let next = crate::tz::add_months(label, 1).unwrap();
        let first = crate::period::period_start(label, 15);
        let after = crate::period::period_start(next, 15);
        let last = after.previous_day().unwrap();
        let rule = request(
            &app,
            &owner,
            Method::POST,
            "/api/rules",
            Some(json!({
                "account_id": fx.acc, "kind": "expense", "amount": "30", "freq": "monthly",
                "anchor": first.to_string(), "category_id": fx.own_cat, "tag_ids": [fx.tag]
            })),
        )
        .await;
        for (day, amount) in [(last, "50"), (after, "999")] {
            request(
                &app,
                &owner,
                Method::POST,
                "/api/entries",
                Some(json!({
                    "account_id": fx.acc, "kind": "income", "amount": amount,
                    "occurred_at": format!("{day}T20:00:00Z"), "idempotency_key": day.to_string()
                })),
            )
            .await;
        }
        let budget = request(
            &app,
            &owner,
            Method::POST,
            "/api/budgets",
            Some(json!({
                "name": "Prueba", "category_id": fx.own_cat, "limit": "100", "start_month": month
            })),
        )
        .await;

        let period = format!("month={month}&include_planned=true");
        let list_path = format!("/api/entries?{period}");
        let list = request(&app, &owner, Method::GET, &list_path, None).await;
        assert_eq!(list.as_array().unwrap().len(), 2);
        assert_eq!(list[0]["rule_id"], rule["id"]);
        assert_eq!(list[0]["occurrence_date"], first.to_string());
        assert_eq!(list[0]["tags"][0]["id"], fx.tag.to_string());
        assert_eq!(list[0]["projection"]["freq"], "monthly");
        assert_eq!(list[1]["planned"], true);
        let explicit = format!("/api/entries?from={first}&to={after}&include_planned=true");
        let shared = request(&app, &viewer, Method::GET, &explicit, None).await;
        assert_eq!(shared[0]["id"], list[0]["id"]);
        assert_eq!(shared[0]["shared"], true);
        request(
            &app,
            &viewer,
            Method::PATCH,
            "/api/me",
            Some(json!({"timezone": "America/Los_Angeles"})),
        )
        .await;
        let previous = first.previous_day().unwrap();
        let in_viewer_zone = request(
            &app,
            &viewer,
            Method::GET,
            &format!("/api/entries?from={previous}&to={first}&include_planned=true"),
            None,
        )
        .await;
        assert_eq!(in_viewer_zone[0]["id"], list[0]["id"]);
        assert!(
            in_viewer_zone[0]["occurred_local"]
                .as_str()
                .unwrap()
                .starts_with(&format!("{previous}T"))
        );
        assert_eq!(
            request(&app, &stranger, Method::GET, &explicit, None).await,
            json!([])
        );
        assert_eq!(
            request(
                &app,
                &owner,
                Method::GET,
                &format!("{list_path}&exclude={}", fx.acc),
                None
            )
            .await,
            json!([])
        );
        assert_eq!(
            request(
                &app,
                &owner,
                Method::GET,
                &format!("/api/entries?month={month}&include_planned=false"),
                None
            )
            .await,
            json!([])
        );

        let sum = request(
            &app,
            &owner,
            Method::GET,
            &format!("/api/summary?{period}"),
            None,
        )
        .await;
        assert_eq!(sum["expenses"], "30.00");
        assert_eq!(sum["incomes"], "50.00");
        assert_eq!(sum["left"], "20.00");
        assert_eq!(sum["days"][0]["planned_expenses"], "30.00");
        let actual = request(
            &app,
            &owner,
            Method::GET,
            &format!("/api/summary?month={month}&include_planned=false"),
            None,
        )
        .await;
        assert_eq!(actual["left"], "0.00");

        let graph = request(
            &app,
            &owner,
            Method::GET,
            &format!("/api/graphs?{period}&kind=expense"),
            None,
        )
        .await;
        let drilldown = request(
            &app,
            &owner,
            Method::GET,
            &format!("/api/graphs/entries?{period}&kind=expense&tag={}", fx.tag),
            None,
        )
        .await;
        assert_eq!(graph["total"], "30.00");
        assert_eq!(drilldown["total"], graph["total"]);
        assert_eq!(drilldown["items"][0]["id"], list[0]["id"]);

        let budget = request(
            &app,
            &owner,
            Method::GET,
            &format!("/api/budgets/{}?{period}", budget["id"].as_str().unwrap()),
            None,
        )
        .await;
        assert_eq!(budget["spent"], "30.00");
        let planning = request(
            &app,
            &owner,
            Method::GET,
            &format!("/api/planning?from={month}&months=1&estimates=false&include_planned=true"),
            None,
        )
        .await;
        assert_eq!(planning["months"][0]["incomes"]["planned"], "50.00");
        assert_eq!(planning["months"][0]["expenses"]["planned"], "30.00");
        assert_eq!(planning["upcoming"].as_array().unwrap().len(), 2);
        let planning_off = request(
            &app,
            &owner,
            Method::GET,
            &format!("/api/planning?from={month}&months=1&include_planned=false"),
            None,
        )
        .await;
        assert_eq!(planning_off["months"][0]["incomes"]["planned"], "0.00");
        assert_eq!(planning_off["months"][0]["expenses"]["planned"], "0.00");
        assert_eq!(planning_off["upcoming"], json!([]));
        for (include, expected) in [(true, 2), (false, 0)] {
            let export = request(&app, &owner, Method::POST, "/api/exports", Some(json!({
                "format": "csv", "kinds": ["income", "expense"], "from": first.to_string(), "to": last.to_string(),
                "attachments": false, "include_planned": include
            }))).await;
            assert_eq!(export["count"], expected);
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn recorded_occurrence_replaces_its_preview_in_both_modes(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st.clone(), "/nonexistent");
        let owner = login(&app, "owner@x.io").await;
        let tz = "America/Costa_Rica";
        let day = local_date(OffsetDateTime::now_utc(), tz);
        let next = day.next_day().unwrap();
        let r = request(
            &app,
            &owner,
            Method::POST,
            "/api/rules",
            Some(json!({
                "account_id": fx.acc, "kind": "expense", "amount": "30", "freq": "monthly",
                "anchor": day.to_string(), "category_id": fx.own_cat,
            })),
        )
        .await;
        let list = format!("/api/entries?from={day}&to={next}");
        let projected = request(
            &app,
            &owner,
            Method::GET,
            &format!("{list}&include_planned=true"),
            None,
        )
        .await;
        assert_eq!(projected.as_array().unwrap().len(), 1);
        assert_eq!(projected[0]["planned"], true);
        let mut tx = crate::db::as_user(&st.pool, fx.owner).await.unwrap();
        let id = crate::notify::triggers::make_occurrence(
            &mut tx,
            r["id"].as_str().unwrap().parse().unwrap(),
            day,
            tz,
        )
        .await
        .unwrap()
        .unwrap();
        tx.commit().await.unwrap();
        for include in [true, false] {
            let actual = request(
                &app,
                &owner,
                Method::GET,
                &format!("{list}&include_planned={include}"),
                None,
            )
            .await;
            assert_eq!(actual.as_array().unwrap().len(), 1);
            assert_eq!(actual[0]["id"], id.to_string());
            assert_eq!(actual[0]["planned"], false);
            assert!(actual[0]["projection"].is_null());
        }
    }

    #[sqlx::test(migrations = "../../migrations")]
    async fn toggle_on_off_and_omitted_give_exact_totals_and_never_move_balances(pool: PgPool) {
        let st = testutil::state(pool);
        let fx = testutil::shared_fixture(&st).await;
        let app = crate::app(st.clone(), "/nonexistent");
        let owner = login(&app, "owner@x.io").await;
        let tz = "America/Costa_Rica";
        let today = local_date(OffsetDateTime::now_utc(), tz);
        // A financial month that began two days ago (or on the 28th at the latest), so a past entry,
        // entries up to six days ahead and the rule's next week are all inside it.
        let start_day = u8::min(today.saturating_sub(time::Duration::days(2)).day(), 28);
        request(
            &app,
            &owner,
            Method::PATCH,
            "/api/me",
            Some(json!({"month_start_day": start_day})),
        )
        .await;
        let label = crate::period::label_of(today, u32::from(start_day));
        let month = crate::dates::fmt_ym(label);
        let first = crate::period::period_start(label, u32::from(start_day));
        let after = crate::period::period_start(
            crate::tz::add_months(label, 1).unwrap(),
            u32::from(start_day),
        );
        let ahead = |n: i64| today.saturating_add(time::Duration::days(n));
        assert!(first < today && ahead(6) < after);
        // The fixture's 1000 expense (2026-10-15) must stay outside the tested period, whatever today is.
        assert!(crate::testutil::day("2026-10-15") < first);

        let saving = request(
            &app,
            &owner,
            Method::POST,
            "/api/accounts",
            Some(json!({"name": "Ahorro", "currency": "CRC"})),
        )
        .await;
        let mut n = 0;
        for (kind, amount, day) in [
            ("expense", "100", ahead(-1)),
            ("expense", "200", ahead(3)),
            ("income", "500", ahead(2)),
        ] {
            n += 1;
            request(
                &app,
                &owner,
                Method::POST,
                "/api/entries",
                Some(json!({
                    "account_id": fx.acc, "kind": kind, "amount": amount,
                    "category_id": (kind == "expense").then_some(fx.own_cat),
                    "occurred_at": format!("{day}T18:00:00Z"), "idempotency_key": format!("k{n}")
                })),
            )
            .await;
        }
        request(
            &app,
            &owner,
            Method::POST,
            "/api/transfers",
            Some(json!({
                "from_account": fx.acc, "to_account": saving["id"], "amount": "400",
                "occurred_at": format!("{}T12:00", ahead(4)), "idempotency_key": "t1"
            })),
        )
        .await;
        // Weekly 30: yesterday's occurrence is recorded, next week's exists only as a preview.
        let rule = request(
            &app,
            &owner,
            Method::POST,
            "/api/rules",
            Some(json!({
                "account_id": fx.acc, "kind": "expense", "amount": "30", "freq": "weekly",
                "anchor": ahead(-1).to_string(), "end_date": ahead(6).to_string(),
                "category_id": fx.own_cat
            })),
        )
        .await;
        let mut tx = crate::db::as_user(&st.pool, fx.owner).await.unwrap();
        crate::notify::triggers::make_occurrence(
            &mut tx,
            rule["id"].as_str().unwrap().parse().unwrap(),
            ahead(-1),
            tz,
        )
        .await
        .unwrap()
        .unwrap();
        tx.commit().await.unwrap();
        let budget = request(
            &app,
            &owner,
            Method::POST,
            "/api/budgets",
            Some(json!({
                "name": "Prueba", "category_id": fx.own_cat, "limit": "1000", "start_month": month
            })),
        )
        .await;

        let balances = |accounts: &Value| {
            accounts
                .as_array()
                .unwrap()
                .iter()
                .map(|a| (a["name"].as_str().unwrap().to_owned(), a["balance"].clone()))
                .collect::<Vec<_>>()
        };
        let before = balances(&request(&app, &owner, Method::GET, "/api/accounts", None).await);
        // (query suffix, expenses, incomes, left, export rows)
        let modes = [
            ("&include_planned=true", "360.00", "500.00", "140.00", 5),
            ("&include_planned=false", "130.00", "0.00", "-130.00", 2),
            // Clients that never send the parameter: the totals of v2026.12.1, the export lists
            // every recorded entry whatever its date (no previews).
            ("", "130.00", "0.00", "-130.00", 4),
        ];
        for (q, expenses, incomes, left, rows) in modes {
            let sum = request(
                &app,
                &owner,
                Method::GET,
                &format!("/api/summary?month={month}{q}"),
                None,
            )
            .await;
            assert_eq!(
                (&sum["expenses"], &sum["incomes"], &sum["left"]),
                (&json!(expenses), &json!(incomes), &json!(left)),
                "summary{q}"
            );
            let graph = request(
                &app,
                &owner,
                Method::GET,
                &format!("/api/graphs?month={month}&kind=expense{q}"),
                None,
            )
            .await;
            assert_eq!(graph["total"], expenses, "graphs{q}");
            let spent = request(
                &app,
                &owner,
                Method::GET,
                &format!(
                    "/api/budgets/{}?month={month}{q}",
                    budget["id"].as_str().unwrap()
                ),
                None,
            )
            .await;
            assert_eq!(spent["spent"], expenses, "budget{q}");
            let export = request(
                &app,
                &owner,
                Method::POST,
                "/api/exports",
                Some(json!({
                    "format": "csv", "kinds": ["income", "expense"], "from": first.to_string(),
                    "to": after.previous_day().unwrap().to_string(), "attachments": false,
                    "include_planned": match q { "&include_planned=true" => json!(true),
                        "&include_planned=false" => json!(false), _ => Value::Null }
                })),
            )
            .await;
            assert_eq!(export["count"], rows, "export{q}");
            assert_eq!(
                balances(&request(&app, &owner, Method::GET, "/api/accounts", None).await),
                before,
                "balances{q}"
            );
        }
        // Casa: the fixture's 1000, yesterday's 100 and the recorded 30; nothing from the future.
        let balance = |name: &str| before.iter().find(|b| b.0 == name).unwrap().1.clone();
        assert_eq!(balance("Casa"), json!("-1130.0000"));
        assert_eq!(balance("Ahorro"), json!("0.0000"));
    }
}
