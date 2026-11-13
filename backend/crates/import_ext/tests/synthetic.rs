use chrono::NaiveDate;
use import_ext::{
    anonymize::{Recorded, anonymize},
    http::{next_link, retry_after},
    plan::{Kind, MarkerTags, Skip, local_noon, marker_tags, plan_entry},
    source::{Entry, exact},
};
use serde_json::value::RawValue;

fn raw(value: &str) -> Box<RawValue> {
    RawValue::from_string(value.into()).unwrap()
}

fn entry(amount: &str) -> Entry {
    serde_json::from_value(serde_json::json!({
        "id": "1", "amount": serde_json::from_str::<serde_json::Value>(amount).unwrap(),
        "currency": { "code": "CRC" }, "date": "2026-01-05", "account": "a1"
    }))
    .unwrap()
}

#[test]
fn exact_reads_number_text() {
    assert_eq!(exact(&raw("0.1")), "0.1".parse().ok());
    assert_eq!(exact(&raw("-12345.67")), "-12345.67".parse().ok());
    assert_eq!(exact(&raw("1e2")), "100".parse().ok());
    assert_eq!(exact(&raw("12.3400")), "12.34".parse().ok());
    assert_eq!(exact(&raw("\"12\"")), None);
    assert_eq!(
        exact(&raw("0.30000000000000004")),
        "0.30000000000000004".parse().ok()
    );
}

#[test]
fn plan_entry_kinds() {
    let today = NaiveDate::from_ymd_opt(2026, 1, 5).unwrap();
    let markers = MarkerTags {
        unreviewed: vec![],
        guessed: vec![],
    };
    let mut e = entry("-1500.5");
    assert_eq!(
        plan_entry(&e, "CRC", "CRC", today, &markers).unwrap().kind,
        Kind::Expense
    );
    e.amount = raw("2000");
    assert_eq!(
        plan_entry(&e, "CRC", "CRC", today, &markers).unwrap().kind,
        Kind::Income
    );
    e.transaction =
        Some(serde_json::from_value(serde_json::json!({"id":"9","account":"a2"})).unwrap());
    assert_eq!(
        plan_entry(&e, "CRC", "CRC", today, &markers).unwrap().kind,
        Kind::Transfer
    );
    e.transaction = None;
    e.category = Some("reconciliation".into());
    assert_eq!(
        plan_entry(&e, "CRC", "CRC", today, &markers).unwrap().kind,
        Kind::Adjustment
    );
    e.category = None;
    e.amount = raw("0");
    assert_eq!(
        plan_entry(&e, "CRC", "CRC", today, &markers),
        Err(Skip::ZeroAmount)
    );
    e.amount = raw("12.34567");
    assert_eq!(
        plan_entry(&e, "CRC", "CRC", today, &markers),
        Err(Skip::BadAmount)
    );
    e.id = "7-0T".into();
    assert_eq!(
        plan_entry(&e, "CRC", "CRC", today, &markers),
        Err(Skip::Template)
    );
    e.id = "7".into();
    e.amount = raw("1");
    e.date = "2026-01-06".into();
    assert_eq!(
        plan_entry(&e, "CRC", "CRC", today, &markers),
        Err(Skip::Future)
    );
    e.date = "2026-1-5".into();
    assert_eq!(
        plan_entry(&e, "CRC", "CRC", today, &markers),
        Err(Skip::BadDate)
    );
}

/// The source's account-side amount is rounded to cents per entry (its balance is the sum of
/// those); midpoints go away from zero.
#[test]
fn plan_entry_cross_currency_rounds_each_entry_to_cents() {
    let today = NaiveDate::from_ymd_opt(2026, 1, 5).unwrap();
    let m = MarkerTags::default();
    for (amount, rate, want) in [
        ("-1", "8", "-0.13"),
        ("1", "8", "0.13"),
        ("-10", "3", "-3.33"),
        ("-10", "0.002", "-5000"),
    ] {
        let mut e = entry(amount);
        e.currency.code = "USD".into();
        e.currency.rate = Some(raw(rate));
        let got = plan_entry(&e, "CRC", "CRC", today, &m).unwrap().amount;
        assert_eq!(got.to_string(), want, "{amount}/{rate}");
    }
}

#[test]
fn plan_entry_cross_currency() {
    let today = NaiveDate::from_ymd_opt(2026, 1, 5).unwrap();
    let mut e = entry("-10");
    e.currency.code = "USD".into();
    e.currency.rate = Some(raw("0.002"));
    assert_eq!(
        plan_entry(
            &e,
            "CRC",
            "CRC",
            today,
            &MarkerTags {
                unreviewed: vec![],
                guessed: vec![],
            }
        )
        .unwrap()
        .amount
        .to_string(),
        "-5000"
    );
    e.currency.rate = None;
    assert_eq!(
        plan_entry(
            &e,
            "CRC",
            "CRC",
            today,
            &MarkerTags {
                unreviewed: vec![],
                guessed: vec![],
            }
        ),
        Err(Skip::BadAmount)
    );
}

#[test]
fn local_noon_keeps_the_date() {
    let date = NaiveDate::from_ymd_opt(2026, 10, 31).unwrap();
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

#[test]
fn next_link_same_origin_only() {
    assert_eq!(
        next_link(
            "<https://src.example/entries?page=1>; rel=\"next\", <https://src.example/entries?page=2>; rel=\"last\"",
            "https://src.example/entries?page=0",
            "https://src.example"
        ),
        Ok(Some("https://src.example/entries?page=1".into()))
    );
    assert_eq!(
        next_link(
            "<https://src.example/entries?page=2>; rel=\"last\"",
            "https://src.example/entries?page=0",
            "https://src.example"
        ),
        Ok(None)
    );
    assert_eq!(
        next_link(
            "<https://src.example/entries?page=2>; rel=\"prev next\"",
            "https://src.example/entries?page=0",
            "https://src.example"
        ),
        Ok(Some("https://src.example/entries?page=2".into()))
    );
    assert_eq!(
        next_link(
            "<https://src.example/entries?accounts=1,2&page=2>; rel=\"next\", <https://src.example/entries?page=9>; rel=\"last\"",
            "https://src.example/entries?page=0",
            "https://src.example"
        ),
        Ok(Some(
            "https://src.example/entries?accounts=1,2&page=2".into()
        ))
    );
    assert_eq!(
        next_link(
            "<https://src.example/entries?accounts=1,2&page=2>; rel=\"last\", <https://src.example/entries?page=9>; rel=\"next\"",
            "https://src.example/entries?page=0",
            "https://src.example"
        ),
        Ok(Some("https://src.example/entries?page=9".into()))
    );
    assert_eq!(
        next_link(
            "<https://evil.example/x>; rel=\"next\"",
            "https://src.example/entries?page=0",
            "https://src.example"
        ),
        Err(())
    );
    assert_eq!(
        next_link(
            "<https://src.example.evil/x>; rel=\"next\"",
            "https://src.example/entries?page=0",
            "https://src.example"
        ),
        Err(())
    );
}

#[test]
fn next_link_resolves_relative_references() {
    let (req, base) = ("https://src.example/entries?page=0", "https://src.example");
    let link = |u: &str| format!("<{u}>; rel=\"next\"");
    assert_eq!(
        next_link(&link("/entries?per_page=9&page=1"), req, base),
        Ok(Some("https://src.example/entries?per_page=9&page=1".into()))
    );
    assert_eq!(
        next_link(&link("entries?page=1"), req, base),
        Ok(Some("https://src.example/entries?page=1".into()))
    );
    assert_eq!(
        next_link(&link("?page=1"), req, base),
        Ok(Some("https://src.example/entries?page=1".into()))
    );
    // Scheme-relative to another host is still another origin.
    assert_eq!(next_link(&link("//evil.example/x"), req, base), Err(()));
}

#[test]
fn next_link_resolution_cannot_leave_the_base() {
    let (req, base) = (
        "https://x.example/v2/entries?page=1",
        "https://x.example/v2",
    );
    let link = |u: &str| format!("<{u}>; rel=\"next\"");
    let next = |u: &str| next_link(&link(u), req, base);
    for bad in [
        "/\\evil.example/x",
        "\\\\evil.example/x",
        "//evil.example/x",
        "/other",
        "/../admin",
        "../../admin",
        "/v2/../admin",
        "/v2/%2e%2e/admin",
        "https://user@x.example/v2/entries",
        "https://x.example@evil.example/v2/entries",
        "https://x.example.evil/v2/x",
        "/v2/entries\t?x",
        "/v2/entries\n",
        "/v2/ entries",
        "/v2/\u{0}x",
    ] {
        assert_eq!(next(bad), Err(()), "{bad:?}");
    }
    // `https:evil` is a relative path in the same scheme: it may resolve only inside the base.
    assert!(
        next("https:evil").is_err()
            || next("https:evil")
                .unwrap()
                .unwrap()
                .starts_with("https://x.example/v2/")
    );
    assert_eq!(
        next("/v2/entries?page=2"),
        Ok(Some("https://x.example/v2/entries?page=2".into()))
    );
    assert_eq!(
        next("entries?page=2"),
        Ok(Some("https://x.example/v2/entries?page=2".into()))
    );
    // An encoded `@` in the path stays a path character.
    assert_eq!(
        next("/v2/a%40evil.example"),
        Ok(Some("https://x.example/v2/a%40evil.example".into()))
    );
    // A base without a path still guards the origin boundary.
    assert_eq!(
        next_link(
            &link("/x"),
            "https://x.example/entries",
            "https://x.example"
        ),
        Ok(Some("https://x.example/x".into()))
    );
}

#[test]
fn retry_after_caps() {
    assert_eq!(retry_after(Some("3"), 0).as_secs(), 3);
    assert_eq!(retry_after(Some("999"), 0).as_secs(), 60);
    assert_eq!(retry_after(None, 2).as_secs(), 4);
    assert_eq!(retry_after(Some("soon"), 0).as_secs(), 1);
}

#[test]
fn plan_entry_markers() {
    let mut e = entry("1");
    e.tags = vec!["unrev".into(), "guessed".into(), "t1".into()];
    e.desc = Some("Super  [#0a1b2c3d] ".into());
    let m = MarkerTags {
        unreviewed: vec!["unrev".into()],
        guessed: vec!["guessed".into()],
    };
    let p = plan_entry(
        &e,
        "CRC",
        "CRC",
        NaiveDate::from_ymd_opt(2026, 1, 5).unwrap(),
        &m,
    )
    .unwrap();
    assert_eq!(
        (p.review_state, p.tags, p.description, p.external_ref),
        (
            "unreviewed",
            vec!["t1".into()],
            "Super".into(),
            Some("0a1b2c3d".into())
        )
    );
    e.desc = Some("x".repeat(600));
    let p = plan_entry(
        &e,
        "CRC",
        "CRC",
        NaiveDate::from_ymd_opt(2026, 1, 5).unwrap(),
        &m,
    )
    .unwrap();
    assert_eq!((p.description.len(), p.truncated), (500, true));
}

#[test]
fn plan_entry_rates_and_location() {
    let mut e = entry("1");
    e.currency.code = "USD".into();
    e.currency.main_rate = Some(raw("0.002"));
    let today = NaiveDate::from_ymd_opt(2026, 1, 5).unwrap();
    let m = MarkerTags::default();
    assert_eq!(
        plan_entry(&e, "USD", "CRC", today, &m).unwrap().crc_per_usd,
        "500".parse().ok()
    );
    e.currency.main_rate = None;
    assert_eq!(
        plan_entry(&e, "USD", "CRC", today, &m).unwrap().crc_per_usd,
        None
    );
    e.currency.main_rate = Some(raw("0"));
    assert_eq!(
        plan_entry(&e, "USD", "CRC", today, &m).unwrap().crc_per_usd,
        None
    );
    e.currency.code = "CRC".into();
    e.currency.main_rate = Some(raw("455.12"));
    assert_eq!(
        plan_entry(&e, "CRC", "USD", today, &m).unwrap().crc_per_usd,
        "455.12".parse().ok()
    );
    e.currency.main_rate = Some(raw("1"));
    e.location = Some(
        serde_json::from_value(serde_json::json!({"latitude":9.9325123,"longitude":-84.0812345}))
            .unwrap(),
    );
    assert_eq!(
        plan_entry(&e, "CRC", "CRC", today, &m)
            .unwrap()
            .location
            .unwrap()
            .0
            .to_string(),
        "9.932512"
    );
    e.location =
        Some(serde_json::from_value(serde_json::json!({"latitude":95,"longitude":0})).unwrap());
    assert_eq!(
        plan_entry(&e, "CRC", "CRC", today, &m).unwrap().location,
        None
    );
}

#[test]
fn synthetic_fixtures_parse() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/synthetic/");
    let me: import_ext::source::Me =
        serde_json::from_str(&std::fs::read_to_string(format!("{root}me.json")).unwrap()).unwrap();
    let accounts: Vec<import_ext::source::Account> =
        serde_json::from_str(&std::fs::read_to_string(format!("{root}accounts.json")).unwrap())
            .unwrap();
    let categories: Vec<import_ext::source::Category> =
        serde_json::from_str(&std::fs::read_to_string(format!("{root}categories.json")).unwrap())
            .unwrap();
    let tags: Vec<import_ext::source::Tag> =
        serde_json::from_str(&std::fs::read_to_string(format!("{root}tags.json")).unwrap())
            .unwrap();
    let entries: Vec<Entry> =
        serde_json::from_str(&std::fs::read_to_string(format!("{root}entries.json")).unwrap())
            .unwrap();
    let _: std::collections::BTreeMap<String, Vec<import_ext::source::CategorySum>> =
        serde_json::from_str(
            &std::fs::read_to_string(format!("{root}category_sums.json")).unwrap(),
        )
        .unwrap();
    let markers = marker_tags(&tags);
    for e in &entries {
        let account = accounts.iter().find(|a| a.id == e.account).unwrap();
        assert!(
            plan_entry(
                e,
                &account.currency.code,
                &me.currency.main,
                NaiveDate::from_ymd_opt(2026, 1, 5).unwrap(),
                &markers
            )
            .is_ok()
                || !plan_entry(
                    e,
                    &account.currency.code,
                    &me.currency.main,
                    NaiveDate::from_ymd_opt(2026, 1, 5).unwrap(),
                    &markers
                )
                .unwrap_err()
                .code()
                .is_empty()
        );
    }
    assert_eq!(categories.len(), 3);
}

#[test]
fn anonymize_keeps_structure() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/synthetic/");
    let recorded = Recorded {
        me: serde_json::from_str(&std::fs::read_to_string(format!("{root}me.json")).unwrap())
            .unwrap(),
        accounts: serde_json::from_str(
            &std::fs::read_to_string(format!("{root}accounts.json")).unwrap(),
        )
        .unwrap(),
        categories: serde_json::from_str(
            &std::fs::read_to_string(format!("{root}categories.json")).unwrap(),
        )
        .unwrap(),
        tags: serde_json::from_str(&std::fs::read_to_string(format!("{root}tags.json")).unwrap())
            .unwrap(),
        entries: serde_json::from_str(
            &std::fs::read_to_string(format!("{root}entries.json")).unwrap(),
        )
        .unwrap(),
        sums: serde_json::from_str(
            &std::fs::read_to_string(format!("{root}category_sums.json")).unwrap(),
        )
        .unwrap(),
    };
    let output = anonymize(recorded.clone(), 7);
    let again = anonymize(recorded.clone(), 7);
    let other = anonymize(recorded, 8);
    assert_eq!(output.accounts.len(), again.accounts.len());
    assert_eq!(output.entries.len(), again.entries.len());
    assert_eq!(
        serde_json::to_string(&output.entries).unwrap(),
        serde_json::to_string(&again.entries).unwrap()
    );
    assert_ne!(
        serde_json::to_string(&output.entries).unwrap(),
        serde_json::to_string(&other.entries).unwrap()
    );
    assert!(
        output
            .entries
            .iter()
            .all(|entry| !entry.desc.as_deref().unwrap_or("").contains("Market"))
    );
    assert!(
        output
            .accounts
            .iter()
            .all(|account| account.name.starts_with("Account "))
    );
    assert!(output.tags.iter().all(|tag| tag.name != "normal"));
    for entry in &output.entries {
        if let Some(txn) = &entry.transaction {
            let pair = output
                .entries
                .iter()
                .find(|other| other.id == txn.id.clone().unwrap())
                .unwrap();
            assert_eq!(
                pair.transaction.as_ref().unwrap().id.as_deref(),
                Some(entry.id.as_str())
            );
            assert_eq!(
                exact(&entry.amount).unwrap().abs(),
                exact(&pair.amount).unwrap().abs()
            );
        }
    }
    for account in &output.accounts {
        let sum: rust_decimal::Decimal = output
            .entries
            .iter()
            .filter(|entry| entry.account == account.id)
            .map(|entry| exact(&entry.amount).unwrap())
            .sum();
        assert_eq!(exact(account.balance.as_deref().unwrap()).unwrap(), sum);
    }
    let entry = output
        .entries
        .iter()
        .find(|entry| entry.category.as_deref() == Some("2"))
        .unwrap();
    let converted = exact(&entry.amount)
        .unwrap()
        .checked_div(exact(entry.currency.main_rate.as_deref().unwrap()).unwrap())
        .unwrap();
    assert!(converted.scale() > 2);
    let sum = output
        .sums
        .get("2026-01")
        .unwrap()
        .iter()
        .find(|sum| sum.category == "2")
        .unwrap();
    assert_eq!(
        exact(sum.expenses.as_ref().unwrap().sum.as_ref()).unwrap(),
        (-converted).round_dp(2)
    );
}

#[test]
fn name_override_false_means_none() {
    let a: import_ext::source::Tag =
        serde_json::from_str(r#"{"id":"1","name":"x","name_override":false}"#).unwrap();
    assert_eq!(a.name_override, None);
    let a: import_ext::source::Tag =
        serde_json::from_str(r#"{"id":"1","name":"x","name_override":"y"}"#).unwrap();
    assert_eq!(a.name_override.as_deref(), Some("y"));
}

#[test]
fn marker_tags_keep_every_id() {
    let tag = |id: &str, name: &str| -> import_ext::source::Tag {
        serde_json::from_value(serde_json::json!({"id": id, "name": name})).unwrap()
    };
    let m = import_ext::plan::marker_tags(&[
        tag("1", "auto-unreviewed"),
        tag("2", "Auto-Guessed"),
        tag("3", "AUTO-UNREVIEWED"),
        tag("4", "auto-guessed"),
        tag("5", "food"),
    ]);
    assert_eq!(m.unreviewed, ["1", "3"]);
    assert_eq!(m.guessed, ["2", "4"]);
    let today = NaiveDate::from_ymd_opt(2026, 1, 5).unwrap();
    for (tags, want, left) in [
        (vec!["3", "5"], "unreviewed", vec!["5"]),
        (vec!["4", "2"], "guessed", vec![]),
        (vec!["4", "1", "5"], "unreviewed", vec!["5"]),
    ] {
        let mut e = entry("-1");
        e.tags = tags.iter().map(|t| t.to_string()).collect();
        let p = plan_entry(&e, "CRC", "CRC", today, &m).unwrap();
        assert_eq!(
            (p.review_state, p.tags),
            (want, left.iter().map(|t| t.to_string()).collect::<Vec<_>>())
        );
    }
}

#[test]
fn anonymize_hides_amounts_dates_and_names() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/synthetic/");
    let read = |n: &str| std::fs::read_to_string(format!("{root}{n}.json")).unwrap();
    let mut entry: Entry = serde_json::from_str::<Vec<Entry>>(&read("entries"))
        .unwrap()
        .remove(0);
    entry.transaction = None;
    entry.id = "1".into();
    let mut twin = entry.clone();
    twin.id = "2".into();
    let mut categories: Vec<import_ext::source::Category> =
        serde_json::from_str(&read("categories")).unwrap();
    categories[0].name = "Private Hobby".into();
    let mut me: import_ext::source::Me = serde_json::from_str(&read("me")).unwrap();
    me.joined = Some("2019-07-23T10:00:00Z".into());
    let out = anonymize(
        Recorded {
            me,
            accounts: serde_json::from_str(&read("accounts")).unwrap(),
            categories,
            tags: Vec::new(),
            entries: vec![entry.clone(), twin],
            sums: Default::default(),
        },
        3,
    );
    // identical real amounts get different factors: no single factor opens the whole file
    assert_ne!(out.entries[0].amount.get(), out.entries[1].amount.get());
    assert_eq!(out.me.joined.as_deref(), Some("2020-01-01"));
    assert_eq!(out.categories[0].name, "Category 1");
    assert_eq!(out.categories[1].name, "Otros");
}
