use chrono::NaiveDate;
use import_ext::{
    plan::{Kind, marker_tags, plan_entry},
    source::{Account, Entry, Tag},
};
use std::path::Path;

fn load<T: serde::de::DeserializeOwned>(name: &str) -> T {
    let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/recorded");
    serde_json::from_slice(&std::fs::read(p.join(name)).unwrap()).unwrap()
}

#[test]
fn recorded_fixtures_parse_and_plan() {
    let accounts: Vec<Account> = load("accounts.json");
    let tags: Vec<Tag> = load("tags.json");
    let entries: Vec<Entry> = load("entries.json");
    let _: serde_json::Value = load("me.json");
    let _: serde_json::Value = load("categories.json");
    let _: std::collections::BTreeMap<String, Vec<import_ext::source::CategorySum>> =
        load("category_sums.json");
    let m = marker_tags(&tags);
    let today = NaiveDate::from_ymd_opt(2026, 11, 1).unwrap();
    let planned: Vec<_> = entries
        .iter()
        .map(|e| {
            let cur = &accounts
                .iter()
                .find(|a| a.id == e.account)
                .unwrap()
                .currency
                .code;
            plan_entry(e, cur, "CRC", today, &m)
        })
        .collect();
    // The recorded window has no transfer, location, repeat or `guessed` entry: the synthetic
    // fixtures cover those.
    let ok: Vec<_> = planned.iter().flatten().collect();
    // Both marker tags exist once per category type in the source: every id must count.
    assert_eq!((m.unreviewed.len(), m.guessed.len()), (2, 2));
    // guessed-tagged entries are all also unreviewed here, and unreviewed wins
    let tagged = |ids: &[String]| {
        entries
            .iter()
            .filter(|e| e.tags.iter().any(|t| ids.contains(t)))
            .count()
    };
    assert_eq!((tagged(&m.unreviewed), tagged(&m.guessed)), (239, 122));
    assert_eq!(
        ok.iter().filter(|p| p.review_state == "unreviewed").count(),
        239
    );
    assert!(ok.iter().all(|p| {
        p.tags
            .iter()
            .all(|t| !m.unreviewed.contains(t) && !m.guessed.contains(t))
    }));
    // rate direction: a USD entry with main CRC is about 455 CRC per USD (main_rate ~0.0022)
    let usd = entries.iter().zip(&planned).find_map(|(e, p)| {
        let p = p.as_ref().ok()?;
        (e.currency.code == "USD").then_some(p)
    });
    let r = usd.and_then(|p| p.crc_per_usd).unwrap();
    assert!(r > rust_decimal::Decimal::from(300) && r < rust_decimal::Decimal::from(700));
    assert!(ok.iter().any(|p| p.kind == Kind::Adjustment));
    assert!(ok.iter().any(|p| p.review_state == "unreviewed"));
    assert!(ok.iter().any(|p| p.external_ref.is_some()));
    assert!(ok.iter().any(|p| p.crc_per_usd.is_some()));
    assert!(
        ok.iter().any(|p| p.kind == Kind::Expense) && ok.iter().any(|p| p.kind == Kind::Income)
    );
}
