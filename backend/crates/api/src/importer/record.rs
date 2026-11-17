//! Developer tools over the read-only client: `record` writes anonymized fixtures, `census`
//! prints counts only. Raw source data lives in memory and is never written anywhere.
use super::{ImportError, Source};
use chrono::{Datelike, Duration, NaiveDate};
use import_ext::{
    anonymize::{Recorded, anonymize},
    plan::{Kind, Planned, marker_tags, plan_entry},
    source::{Account, Category, CategorySum, Entry, Me, Tag, exact},
};
use rust_decimal::Decimal;
use serde::Serialize;
use serde_json::{Value, value::RawValue};
use std::{
    collections::{BTreeMap, HashMap},
    path::Path,
};

fn month_start(d: NaiveDate) -> NaiveDate {
    d.with_day(1).unwrap_or(d)
}

fn next_month(d: NaiveDate) -> NaiveDate {
    (month_start(d) + Duration::days(32))
        .with_day(1)
        .unwrap_or(d)
}

async fn entries_raw(
    src: &Source,
    from: NaiveDate,
    to: NaiveDate,
) -> Result<Vec<Box<RawValue>>, ImportError> {
    src.get_all(&format!("/entries?from={from}&to={to}&per_page=500&page=0"))
        .await
}

/// Sums per month of `[from, to]`, in the main currency.
async fn sums(
    src: &Source,
    main: &str,
    from: NaiveDate,
    to: NaiveDate,
) -> Result<BTreeMap<String, Vec<CategorySum>>, ImportError> {
    let mut out = BTreeMap::new();
    let mut m = month_start(from);
    while m <= to {
        let last = next_month(m) - Duration::days(1);
        let rows = src
            .get(&format!(
                "/categories/sums?from={m}&to={last}&currency={main}"
            ))
            .await?;
        out.insert(m.format("%Y-%m").to_string(), rows);
        m = next_month(m);
    }
    Ok(out)
}

async fn fetch(src: &Source, from: NaiveDate, to: NaiveDate) -> Result<Recorded, ImportError> {
    let me: Me = src.get("/me").await?;
    let entries = entries_raw(src, from, to)
        .await?
        .iter()
        .map(|r| serde_json::from_str(r.get()).map_err(|_| ImportError::Unavailable))
        .collect::<Result<Vec<Entry>, _>>()?;
    Ok(Recorded {
        sums: sums(src, &me.currency.main, from, to).await?,
        accounts: src.get_all("/accounts").await?,
        categories: src.get_all("/categories").await?,
        tags: src.get_all("/tags").await?,
        entries,
        me,
    })
}

fn write<T: Serialize>(dir: &Path, name: &str, v: &T) -> Result<(), ImportError> {
    let b = serde_json::to_vec_pretty(v).map_err(|_| ImportError::Internal)?;
    std::fs::write(dir.join(name), b).map_err(|_| ImportError::Internal)
}

/// GETs the window, anonymizes in memory, writes only the anonymized files to `out`.
pub async fn record(
    src: &Source,
    from: NaiveDate,
    to: NaiveDate,
    out: &Path,
    seed: u64,
) -> Result<(), ImportError> {
    let r = anonymize(fetch(src, from, to).await?, seed);
    std::fs::create_dir_all(out).map_err(|_| ImportError::Internal)?;
    write(out, "me.json", &r.me)?;
    write(out, "accounts.json", &r.accounts)?;
    write(out, "categories.json", &r.categories)?;
    write(out, "tags.json", &r.tags)?;
    write(out, "entries.json", &r.entries)?;
    write(out, "category_sums.json", &r.sums)
}

fn count<K: Ord>(m: &mut BTreeMap<K, i64>, k: K) {
    *m.entry(k).or_default() += 1;
}

/// `key:type` -> rows, so a field that is sometimes a string and sometimes `false` shows up.
fn field_types(rows: &[Value]) -> BTreeMap<String, i64> {
    let mut m = BTreeMap::new();
    for r in rows {
        for (k, v) in r.as_object().into_iter().flatten() {
            let t = match v {
                Value::Null => "null",
                Value::Bool(_) => "bool",
                Value::Number(_) => "num",
                Value::String(_) => "str",
                Value::Array(_) => "arr",
                Value::Object(_) => "obj",
            };
            count(&mut m, format!("{k}:{t}"));
        }
    }
    m
}

/// Counts and shapes only: no amounts, names, ids or descriptions.
pub async fn census(src: &Source, today: NaiveDate) -> Result<Vec<String>, ImportError> {
    let me: Me = src.get("/me").await?;
    let main = me.currency.main.clone();
    let joined = me
        .joined
        .as_deref()
        .and_then(|j| NaiveDate::parse_from_str(j.get(..10).unwrap_or(j), "%Y-%m-%d").ok())
        .ok_or(ImportError::Unavailable)?;
    let mut o = vec![format!("main currency: {main}")];
    for path in ["/accounts", "/categories", "/tags"] {
        let rows: Vec<Value> = src.get_all(path).await?;
        o.push(format!(
            "{path} field types: {:?}; deleted=true: {}",
            field_types(&rows),
            rows.iter()
                .filter(|v| v["deleted"] == Value::Bool(true))
                .count()
        ));
    }
    let accounts: Vec<Account> = src.get_all("/accounts").await?;
    let categories: Vec<Category> = src.get_all("/categories").await?;
    let tags: Vec<Tag> = src.get_all("/tags").await?;
    let raws = entries_raw(src, joined, today + Duration::days(366)).await?;
    let values: Vec<Value> = raws
        .iter()
        .filter_map(|r| serde_json::from_str(r.get()).ok())
        .collect();
    let keys = field_types(&values);
    let flagged = |k: &str| values.iter().filter(|v| v[k] == Value::Bool(true)).count();
    o.push(format!(
        "entries with deleted=true: {}; completed=false: {}",
        flagged("deleted"),
        values
            .iter()
            .filter(|v| v["completed"] == Value::Bool(false))
            .count()
    ));
    let mut entries = Vec::new();
    let mut unparsable = 0;
    for r in &raws {
        match serde_json::from_str::<Entry>(r.get()) {
            Ok(e) => entries.push(e),
            Err(_) => unparsable += 1,
        }
    }
    let m = marker_tags(&tags);
    let cur: HashMap<&str, &str> = accounts
        .iter()
        .map(|a| (a.id.as_str(), a.currency.code.as_str()))
        .collect();
    let by_id: HashMap<&str, &Entry> = entries.iter().map(|e| (e.id.as_str(), e)).collect();
    let mut per_cur = BTreeMap::new();
    for a in &accounts {
        count(&mut per_cur, a.currency.code.clone());
    }
    o.push(format!("accounts per currency: {per_cur:?}"));
    let unsupported = |c: &str| c != "CRC" && c != "USD";
    o.push(format!(
        "unsupported-currency accounts: {}; entries on them: {}",
        accounts
            .iter()
            .filter(|a| unsupported(&a.currency.code))
            .count(),
        entries
            .iter()
            .filter(|e| cur.get(e.account.as_str()).is_some_and(|c| unsupported(c)))
            .count()
    ));
    o.push(format!(
        "entries total: {} (unparsable {unparsable}); categories expense/income: {}/{}; tags: {}",
        raws.len(),
        categories.iter().filter(|c| c.r#type == "expense").count(),
        categories.iter().filter(|c| c.r#type == "income").count(),
        tags.len()
    ));
    o.push(format!("entry field types: {keys:?}"));
    let (mut skips, mut kinds) = (BTreeMap::new(), BTreeMap::new());
    let (mut plans, mut cross, mut loc, mut marker, mut unrev, mut guess) =
        (Vec::new(), 0, 0, 0, 0, 0);
    let (mut dp, mut recurring, mut usd_rate, mut untyped_pair) = (0, 0, 0, 0);
    for e in &entries {
        let ac = cur.get(e.account.as_str()).copied().unwrap_or("");
        if e.currency.code != ac {
            cross += 1;
        }
        if e.repeat.is_some() {
            recurring += 1;
        }
        match plan_entry(e, ac, &main, crate::chrono_bridge::date_in(today), &m) {
            Err(s) => count(&mut skips, s.code()),
            Ok(p) => {
                count(&mut kinds, p.kind.as_str());
                loc += p.location.is_some() as i32;
                marker += p.external_ref.is_some() as i32;
                unrev += (p.review_state == "unreviewed") as i32;
                guess += (p.review_state == "guessed") as i32;
                dp += (p.amount.scale() > 2) as i32;
                usd_rate += p.crc_per_usd.is_some() as i32;
                untyped_pair += (p.kind == Kind::Transfer && p.pair.is_none()) as i32;
                plans.push((e, p));
            }
        }
    }
    o.push(format!("skips: {skips:?}; kinds: {kinds:?}"));
    let unpaired = plans
        .iter()
        .filter(|(e, p)| {
            p.kind == Kind::Transfer
                && !p
                    .pair
                    .as_deref()
                    .and_then(|id| by_id.get(id))
                    .is_some_and(|o| {
                        o.transaction.as_ref().and_then(|t| t.id.as_deref()) == Some(e.id.as_str())
                    })
        })
        .count();
    o.push(format!(
        "unpaired transfers: {unpaired} (without pair id {untyped_pair}); cross-currency entries: {cross}; \
         with location: {loc}; with marker: {marker}; unreviewed: {unrev}; guessed: {guess}; \
         amounts >2 dp: {dp}; with crc_per_usd: {usd_rate}; entries with repeat: {recurring}"
    ));
    let mut sum: HashMap<&str, Decimal> = HashMap::new();
    for (e, p) in &plans {
        *sum.entry(e.account.as_str()).or_default() += p.amount;
    }
    let zero = |v: &Option<Box<RawValue>>| v.as_deref().and_then(exact).unwrap_or_default();
    let (mut off, mut off_init) = (0, 0);
    for a in &accounts {
        let s = sum.get(a.id.as_str()).copied().unwrap_or_default();
        off += (zero(&a.balance) != s) as i32;
        off_init += (zero(&a.balance) != s + zero(&a.initial_balance)) as i32;
    }
    o.push(format!(
        "accounts where balance != sum(entries): {off} of {}; with initial_balance added: {off_init} of {}",
        accounts.len(),
        accounts.len()
    ));
    o.push(format!(
        "accounts with nonzero initial_balance: {}",
        accounts
            .iter()
            .filter(|a| !zero(&a.initial_balance).is_zero())
            .count()
    ));
    o.extend(sum_shape(src, &main, today, &plans).await?);
    Ok(o)
}

/// Sign convention and agreement of `/categories/sums` with the entries, last 3 full months.
async fn sum_shape(
    src: &Source,
    main: &str,
    today: NaiveDate,
    plans: &[(&Entry, Planned)],
) -> Result<Vec<String>, ImportError> {
    let to = month_start(today) - Duration::days(1);
    let from = month_start(month_start(to) - Duration::days(70));
    let all = sums(src, main, from, to).await?;
    let (mut rows, mut neg, mut pos, mut ok, mut bad, mut inc) = (0, 0, 0, 0, 0, 0);
    for (month, list) in &all {
        for s in list {
            let Some(x) = &s.expenses else { continue };
            let Some(v) = exact(&x.sum) else { continue };
            rows += 1;
            neg += v.is_sign_negative() as i32;
            pos += (!v.is_sign_negative() && !v.is_zero()) as i32;
            inc += s.incomes.is_some() as i32;
            let mine: Decimal = plans
                .iter()
                .filter(|(e, p)| {
                    e.date.starts_with(month.as_str())
                        && e.category.as_deref() == Some(s.category.as_str())
                        && p.amount.is_sign_negative()
                        && p.kind == Kind::Expense
                })
                .map(|(e, p)| {
                    let r = e.currency.main_rate.as_deref().and_then(exact);
                    let r = r.unwrap_or(Decimal::ONE);
                    // main_rate = entry units per 1 main unit, hence the division
                    exact(&e.amount).unwrap_or(p.amount) / r
                })
                .sum();
            if (mine.abs() - v.abs()).abs() <= Decimal::new(5, 2) {
                ok += 1;
            } else {
                bad += 1;
            }
        }
    }
    Ok(vec![format!(
        "category sums (3 full months): expense rows {rows}; negative {neg}; positive {pos}; \
         rows also carrying incomes {inc}; |sum| matches entries x main_rate {ok}; differs {bad}"
    )])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        importer::mock,
        secrets,
        testutil::{PW, make_user, state},
    };
    use sqlx::PgPool;

    #[sqlx::test(migrations = "../../migrations")]
    async fn record_writes_only_anonymized(pool: PgPool) {
        let fixtures =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../import_ext/tests/fixtures/synthetic");
        let mut st = state(pool);
        st.fx_allow_private = true;
        let (base, seen) = mock::serve(&fixtures).await;
        st.import_url = Some(base);
        let u = make_user(&st, "a@x.io", PW, false).await;
        secrets::put(&st, Some(u), "import_token", b"tok")
            .await
            .unwrap();
        let src = Source::for_user(&st, u).await.unwrap();
        let out = std::env::temp_dir().join(format!("pw-rec-{}", uuid::Uuid::new_v4()));
        let d = |s| NaiveDate::from_ymd_opt(2026, 1, s).unwrap();
        record(
            &src,
            d(1),
            NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
            &out,
            7,
        )
        .await
        .unwrap();
        assert!(seen.log.lock().unwrap().iter().all(|(m, ..)| m == "GET"));
        let raw = std::fs::read_to_string(fixtures.join("accounts.json")).unwrap();
        let names: Vec<Account> = serde_json::from_str(&raw).unwrap();
        let descs: Vec<Entry> =
            serde_json::from_slice(&std::fs::read(fixtures.join("entries.json")).unwrap()).unwrap();
        let mut written = String::new();
        for f in [
            "me",
            "accounts",
            "categories",
            "tags",
            "entries",
            "category_sums",
        ] {
            written += &std::fs::read_to_string(out.join(format!("{f}.json"))).unwrap();
        }
        for a in &names {
            assert!(!written.contains(&a.name), "account name leaked");
        }
        for e in descs
            .iter()
            .filter_map(|e| e.desc.as_deref())
            .filter(|d| d.len() > 3)
        {
            assert!(!written.contains(e), "description leaked");
        }
        let _ = std::fs::remove_dir_all(out);
    }
}
