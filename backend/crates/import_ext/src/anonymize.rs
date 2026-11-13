use crate::plan::split_marker;
use crate::source::{Account, Category, CategorySum, Entry, Me, SumCount, Tag, exact};
use rust_decimal::Decimal;
use serde_json::value::RawValue;
use std::collections::{BTreeMap, HashMap};

#[derive(Debug, Clone)]
pub struct Recorded {
    pub me: Me,
    pub accounts: Vec<Account>,
    pub categories: Vec<Category>,
    pub tags: Vec<Tag>,
    pub entries: Vec<Entry>,
    pub sums: BTreeMap<String, Vec<CategorySum>>,
}
struct Random(u64);
impl Random {
    // splitmix64: every output is a hashed counter, so one known amount does not expose the next factors
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    /// An independent factor in [0.5, 1.5] with 4 decimals, so rounded amounts cannot be recovered.
    fn decimal(&mut self) -> Decimal {
        Decimal::from(5000 + self.next() % 10001) / Decimal::from(10000)
    }
}
fn raw(value: Decimal) -> Option<Box<RawValue>> {
    RawValue::from_string(value.normalize().to_string()).ok()
}
fn scaled(value: &RawValue, random: &mut Random) -> Option<Box<RawValue>> {
    scaled_by(value, random.decimal())
}
fn scaled_by(value: &RawValue, factor: Decimal) -> Option<Box<RawValue>> {
    let old = exact(value)?;
    let mut new = (old.abs() * factor).round_dp(2);
    if !old.is_zero() && new.is_zero() {
        new = Decimal::new(1, 2);
    }
    if old.is_sign_negative() {
        new = -new;
    }
    raw(new)
}
type CategoryTotals = (Decimal, i64, Decimal, i64);
fn id_map<T>(items: &[T], id: impl Fn(&T) -> &str) -> HashMap<String, String> {
    items
        .iter()
        .enumerate()
        .map(|(i, item)| (id(item).to_owned(), (i + 1).to_string()))
        .collect()
}
fn entry_id(id: &str, number: usize) -> String {
    if let Some((_, suffix)) = id.rsplit_once('-') {
        format!("{number}-{suffix}")
    } else {
        number.to_string()
    }
}

/// Names the merge tests need; every other category name is replaced.
const GENERIC_CATEGORIES: [&str; 14] = [
    "other",
    "otros",
    "food & drinks",
    "comida y bebidas",
    "loans",
    "préstamos",
    "seguro",
    "seguros",
    "salary",
    "salario",
    "reconciliation",
    "conciliación",
    "sin categoría",
    "uncategorized",
];

/// `seed` is for synthetic data in tests; real recordings must pass an unpredictable one.
pub fn anonymize(mut r: Recorded, seed: u64) -> Recorded {
    let mut random = Random(seed);
    let account_ids = id_map(&r.accounts, |v| &v.id);
    let category_ids = id_map(&r.categories, |v| &v.id);
    let tag_ids = id_map(&r.tags, |v| &v.id);
    let entry_ids: HashMap<String, String> = r
        .entries
        .iter()
        .enumerate()
        .map(|(i, v)| (v.id.clone(), entry_id(&v.id, i + 1)))
        .collect();
    for (i, account) in r.accounts.iter_mut().enumerate() {
        account.id = (i + 1).to_string();
        account.name = format!("Account {}", i + 1);
        account.name_override = None;
        if let Some(value) = account
            .initial_balance
            .as_ref()
            .and_then(|v| scaled(v, &mut random))
        {
            account.initial_balance = Some(value);
        }
        if let Some(value) = account.limit.as_ref().and_then(|v| scaled(v, &mut random)) {
            account.limit = Some(value);
        }
    }
    for category in &mut r.categories {
        category.id = category_ids
            .get(&category.id)
            .cloned()
            .unwrap_or_else(|| category.id.clone());
        category.name_override = None;
        if !GENERIC_CATEGORIES.contains(&category.name.trim().to_lowercase().as_str()) {
            category.name = format!("Category {}", category.id);
        }
    }
    for (i, tag) in r.tags.iter_mut().enumerate() {
        tag.id = tag_ids
            .get(&tag.id)
            .cloned()
            .unwrap_or_else(|| tag.id.clone());
        if !matches!(
            tag.name.to_ascii_lowercase().as_str(),
            "auto-unreviewed" | "auto-guessed"
        ) {
            tag.name = format!("tag {}", i + 1);
        }
        tag.name_override = None;
    }
    let mut transfer_factors: HashMap<String, Decimal> = HashMap::new();
    for entry in &mut r.entries {
        entry.id = entry_ids
            .get(&entry.id)
            .cloned()
            .unwrap_or_else(|| entry.id.clone());
        entry.account = account_ids
            .get(&entry.account)
            .cloned()
            .unwrap_or_else(|| entry.account.clone());
        if let Some(category) = &entry.category
            && category != "reconciliation"
        {
            entry.category = category_ids.get(category).cloned();
        }
        entry.tags = entry
            .tags
            .iter()
            .filter_map(|v| tag_ids.get(v).cloned())
            .collect();
        if let Some(transaction) = &mut entry.transaction {
            transaction.id = transaction
                .id
                .as_ref()
                .and_then(|v| entry_ids.get(v).cloned());
            transaction.account = account_ids
                .get(&transaction.account)
                .cloned()
                .unwrap_or_else(|| transaction.account.clone());
        }
        let factor = entry
            .transaction
            .as_ref()
            .and_then(|transaction| transaction.id.as_ref())
            .map(|pair| {
                let key = if entry.id < *pair {
                    format!("{}:{pair}", entry.id)
                } else {
                    format!("{pair}:{}", entry.id)
                };
                *transfer_factors
                    .entry(key)
                    .or_insert_with(|| random.decimal())
            });
        if let Some(value) = factor
            .and_then(|factor| scaled_by(&entry.amount, factor))
            .or_else(|| scaled(&entry.amount, &mut random))
        {
            entry.amount = value;
        }
        let (description, marker) = split_marker(entry.desc.as_deref().unwrap_or(""));
        let n = random.next() as u32;
        entry.desc = Some(if marker.is_some() {
            format!("entry {} [#{n:08x}]", entry.id)
        } else {
            let _ = description;
            format!("entry {}", entry.id)
        });
        if let Some(location) = &mut entry.location {
            let lat = Decimal::new(993, 2) + Decimal::new((random.next() % 2001) as i64 - 1000, 5);
            let lon =
                Decimal::new(-8408, 2) + Decimal::new((random.next() % 2001) as i64 - 1000, 5);
            if let Some(value) = raw(lat) {
                location.latitude = value;
            }
            if let Some(value) = raw(lon) {
                location.longitude = value;
            }
        }
    }
    r.me.joined = r.me.joined.as_ref().map(|_| "2020-01-01".to_owned());
    let mut balances: HashMap<String, Decimal> = HashMap::new();
    let mut counts: HashMap<String, i64> = HashMap::new();
    for entry in &r.entries {
        if let Some(amount) = exact(&entry.amount) {
            *balances.entry(entry.account.clone()).or_default() += amount;
            *counts.entry(entry.account.clone()).or_default() += 1;
        }
    }
    for account in &mut r.accounts {
        account.balance = raw(*balances.get(&account.id).unwrap_or(&Decimal::ZERO));
        account.count = Some(*counts.get(&account.id).unwrap_or(&0));
    }
    let mut sums: BTreeMap<String, BTreeMap<String, CategoryTotals>> = BTreeMap::new();
    for entry in &r.entries {
        let Some(category) = &entry.category else {
            continue;
        };
        let Some(amount) = exact(&entry.amount) else {
            continue;
        };
        let amount = entry
            .currency
            .main_rate
            .as_ref()
            .and_then(|v| exact(v))
            .and_then(|rate| amount.checked_div(rate))
            // the source rounds each converted entry to cents before summing
            .map(|v| {
                v.round_dp_with_strategy(2, rust_decimal::RoundingStrategy::MidpointAwayFromZero)
            })
            .unwrap_or(amount);
        let month: String = entry.date.chars().take(7).collect();
        let row = sums
            .entry(month)
            .or_default()
            .entry(category.clone())
            .or_default();
        if amount.is_sign_negative() {
            row.0 += amount;
            row.1 += 1;
        } else {
            row.2 += amount;
            row.3 += 1;
        }
    }
    r.sums = sums
        .into_iter()
        .map(|(month, values)| {
            (
                month,
                values
                    .into_iter()
                    .filter_map(
                        |(category, (expenses, expense_count, incomes, income_count))| {
                            Some(CategorySum {
                                category,
                                expenses: if expense_count > 0 {
                                    Some(SumCount {
                                        // the source reports expense sums as positive numbers
                                        sum: raw((-expenses).round_dp(2))?,
                                        count: Some(expense_count),
                                    })
                                } else {
                                    None
                                },
                                incomes: if income_count > 0 {
                                    Some(SumCount {
                                        sum: raw(incomes.round_dp(2))?,
                                        count: Some(income_count),
                                    })
                                } else {
                                    None
                                },
                            })
                        },
                    )
                    .collect(),
            )
        })
        .collect();
    r
}
