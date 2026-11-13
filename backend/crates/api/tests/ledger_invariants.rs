//! Gate: ledger invariants under random API operations, and exact Decimal round trips.
#[path = "../src/testutil.rs"]
mod testutil;

use axum::http::{Method, StatusCode};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use sqlx::PgPool;
use testutil::*;
use uuid::Uuid;

const SEED: u64 = 0x5eed_2026;
const RANGE: &str = "from=2026-01-01T00:00:00Z&to=2027-01-01T00:00:00Z";
const AT: &str = "2026-10-20T15:00:00Z";

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// 0.0001 – 99999.9999, 4 dp.
fn amount(r: &mut Rng) -> Decimal {
    Decimal::new(1 + r.below(999_999_999) as i64, 4)
}

fn dec(v: &Value) -> Decimal {
    v.as_str().unwrap().parse().unwrap()
}

async fn get(app: &axum::Router, a: &Auth, uri: &str) -> Vec<Value> {
    let (s, b) = call_as(app.clone(), Method::GET, uri, a, None).await;
    assert_eq!(s, StatusCode::OK, "{b}");
    b.as_array().unwrap().clone()
}

fn pick<'a>(rng: &mut Rng, list: &'a [Value], ok: impl Fn(&Value) -> bool) -> Option<&'a Value> {
    let c: Vec<&Value> = list.iter().filter(|e| ok(e)).collect();
    (!c.is_empty()).then(|| c[rng.below(c.len() as u64) as usize])
}

/// An expense or income that is not a split part.
fn plain(e: &Value) -> bool {
    matches!(e["kind"].as_str(), Some("expense" | "income")) && e["split_parent_id"].is_null()
}

fn parent(e: &Value) -> bool {
    e["is_split_parent"] == true
}

#[sqlx::test(migrations = "../../migrations")]
async fn balance_invariants_hold_under_random_operations(pool: PgPool) {
    let st = state(pool);
    let fx = shared_fixture(&st).await;
    let app = coincraft::app(st, "/nonexistent");
    let o = Auth::Cookie(login(app.clone(), "owner@x.io", PW).await);
    let ed = Auth::Cookie(login(app.clone(), "editor@x.io", PW).await);
    let (s, b) = call_as(
        app.clone(),
        Method::POST,
        "/api/accounts",
        &o,
        Some(json!({"name": "Ahorro", "currency": "CRC", "initial_balance": "250.5"})),
    )
    .await;
    assert_eq!(s, StatusCode::CREATED, "{b}");
    let ahorro: Uuid = b["id"].as_str().unwrap().parse().unwrap();
    // fx.acc ("Casa") is shared edit with the editor; Ahorro is the owner's alone.
    let accs = [fx.acc, ahorro];
    let mut rng = Rng(SEED);
    let mut total: Decimal = get(&app, &o, "/api/accounts")
        .await
        .iter()
        .map(|a| dec(&a["balance"]))
        .sum();
    let entries_uri = format!("/api/entries?{RANGE}");

    let mut ran = [0u32; 7];
    for step in 0..200 {
        let ctx = format!("seed {SEED:#x} step {step}");
        // Own time per step: the list orders by occurred_at, id, so the seed replays the same picks.
        let at = format!("2026-10-20T15:{:02}:{:02}Z", step / 60, step % 60);
        let list = get(&app, &o, &entries_uri).await;
        let op = rng.below(7);
        let target = match op {
            3 => pick(&mut rng, &list, |e| {
                e["kind"] == "expense"
                    && plain(e)
                    && !parent(e)
                    && dec(&e["amount"]).abs() >= Decimal::new(3, 4)
            }),
            4 => pick(&mut rng, &list, parent),
            5 => pick(&mut rng, &list, |e| e["split_parent_id"].is_null()),
            6 => pick(&mut rng, &list, |e| plain(e) && !parent(e)),
            _ => None,
        };
        // No valid target for this op: create instead.
        let op = if op >= 3 && target.is_none() { 0 } else { op };
        ran[op as usize] += 1;
        let id = target.map(|t| t["id"].as_str().unwrap().to_string());
        let (want, (s, b)) = match op {
            0 | 1 => {
                let (who, acc) = if op == 0 {
                    (&o, accs[rng.below(2) as usize])
                } else {
                    (&ed, fx.acc)
                };
                let kind = ["expense", "income"][rng.below(2) as usize];
                let a = amount(&mut rng);
                let r = call_as(
                    app.clone(),
                    Method::POST,
                    "/api/entries",
                    who,
                    Some(
                        json!({"account_id": acc, "kind": kind, "amount": a.to_string(),
                                "occurred_at": at, "idempotency_key": format!("s{step}")}),
                    ),
                )
                .await;
                if r.0 == StatusCode::CREATED {
                    let signed = if kind == "expense" { -a } else { a };
                    assert_eq!(dec(&r.1["amount"]), signed, "{ctx}: sign");
                    total += signed;
                }
                (StatusCode::CREATED, r)
            }
            2 => {
                let from = rng.below(2) as usize;
                let a = amount(&mut rng);
                let r = call_as(
                    app.clone(),
                    Method::POST,
                    "/api/transfers",
                    &o,
                    Some(
                        json!({"from_account": accs[from], "to_account": accs[1 - from],
                                "amount": a.to_string(), "occurred_at": at,
                                "idempotency_key": format!("s{step}")}),
                    ),
                )
                .await;
                if r.0 == StatusCode::CREATED {
                    assert_eq!(
                        (dec(&r.1["out"]["amount"]), dec(&r.1["in"]["amount"])),
                        (-a, a),
                        "{ctx}: transfer legs"
                    );
                }
                (StatusCode::CREATED, r)
            }
            3 => {
                let mut abs = dec(&target.unwrap()["amount"]).abs();
                abs.rescale(4);
                let mut rem = abs.mantissa() as u64;
                let n = 2 + rng.below(2);
                let mut parts = Vec::new();
                for k in (2..=n).rev() {
                    // Leaves at least one unit for each of the k-1 parts still to come.
                    let p = 1 + rng.below(rem - k + 1);
                    rem -= p;
                    parts.push(json!({"amount": Decimal::new(p as i64, 4).to_string()}));
                }
                parts.push(json!({"amount": Decimal::new(rem as i64, 4).to_string()}));
                let r = call_as(
                    app.clone(),
                    Method::PUT,
                    &format!("/api/entries/{}/split", id.unwrap()),
                    &o,
                    Some(json!({ "parts": parts })),
                )
                .await;
                (StatusCode::OK, r)
            }
            4 => {
                let r = call_as(
                    app.clone(),
                    Method::DELETE,
                    &format!("/api/entries/{}/split", id.unwrap()),
                    &o,
                    None,
                )
                .await;
                (StatusCode::OK, r)
            }
            5 => {
                let t = target.unwrap();
                let r = call_as(
                    app.clone(),
                    Method::DELETE,
                    &format!("/api/entries/{}", id.unwrap()),
                    &o,
                    None,
                )
                .await;
                // A transfer takes its pair along (nets zero); a split parent its parts.
                if r.0 == StatusCode::OK && t["kind"] != "transfer" {
                    total -= dec(&t["amount"]);
                }
                (StatusCode::OK, r)
            }
            _ => {
                let t = target.unwrap();
                let a = amount(&mut rng);
                let r = call_as(
                    app.clone(),
                    Method::PATCH,
                    &format!("/api/entries/{}", id.unwrap()),
                    &o,
                    Some(json!({"amount": a.to_string()})),
                )
                .await;
                if r.0 == StatusCode::OK {
                    let signed = if t["kind"] == "expense" { -a } else { a };
                    assert_eq!(dec(&r.1["amount"]), signed, "{ctx}: patch sign");
                    total += signed - dec(&t["amount"]);
                }
                (StatusCode::OK, r)
            }
        };
        assert_eq!(s, want, "{ctx}: op {op}: {b}");

        let list = get(&app, &o, &entries_uri).await;
        let balances = get(&app, &o, "/api/accounts").await;
        for acc in accs {
            let a = balances
                .iter()
                .find(|a| a["id"] == acc.to_string())
                .unwrap();
            let sum: Decimal = list
                .iter()
                .filter(|e| e["account_id"] == acc.to_string() && !parent(e))
                .map(|e| dec(&e["amount"]))
                .sum();
            assert_eq!(
                dec(&a["balance"]),
                dec(&a["initial_balance"]) + sum,
                "{ctx}: balance of {}",
                a["name"]
            );
        }
        let got: Decimal = balances.iter().map(|a| dec(&a["balance"])).sum();
        assert_eq!(
            got, total,
            "{ctx}: total moved by something but expense/income"
        );
    }
    assert!(
        ran.iter().all(|&n| n > 0),
        "seed {SEED:#x}: an op never ran: {ran:?}"
    );
}

#[sqlx::test(migrations = "../../migrations")]
async fn amounts_round_trip_exactly(pool: PgPool) {
    let st = state(pool);
    let fx = shared_fixture(&st).await;
    let app = coincraft::app(st.clone(), "/nonexistent");
    let o = Auth::Cookie(login(app.clone(), "owner@x.io", PW).await);
    for (i, (input, canon)) in [
        ("0.0001", "0.0001"),
        ("1", "1.0000"),
        ("1234.5678", "1234.5678"),
        ("999999999999999.9999", "999999999999999.9999"),
        ("100.10", "100.1000"),
    ]
    .into_iter()
    .enumerate()
    {
        for (kind, sign) in [("expense", "-"), ("income", "")] {
            let (s, b) = call_as(
                app.clone(),
                Method::POST,
                "/api/entries",
                &o,
                Some(json!({"account_id": fx.acc, "kind": kind, "amount": input,
                            "occurred_at": AT, "idempotency_key": format!("{kind}{i}")})),
            )
            .await;
            assert_eq!(s, StatusCode::CREATED, "{input}: {b}");
            let want = format!("{sign}{canon}");
            let id = b["id"].as_str().unwrap().to_string();
            let list = get(&app, &o, &format!("/api/entries?{RANGE}")).await;
            let got = list.iter().find(|e| e["id"] == id).unwrap();
            assert_eq!(
                got["amount"].as_str(),
                Some(want.as_str()),
                "{kind} {input}"
            );
            let mut tx = coincraft::db::as_user(&st.pool, fx.owner).await.unwrap();
            let db = sqlx::query_scalar!(
                r#"SELECT amount::text AS "a!" FROM entry WHERE id = $1"#,
                id.parse::<Uuid>().unwrap()
            )
            .fetch_one(&mut *tx)
            .await
            .unwrap();
            tx.rollback().await.unwrap();
            assert_eq!(db, want, "{kind} {input} in the DB");
        }
    }
}
