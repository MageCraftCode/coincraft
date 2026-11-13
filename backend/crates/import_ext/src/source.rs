use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

/// The source sends `false` when there is no override.
fn override_name<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    Ok(match serde_json::Value::deserialize(d)? {
        serde_json::Value::String(s) => Some(s),
        _ => None,
    })
}

#[derive(Deserialize, Serialize, Debug, Clone)]
pub struct Me {
    pub currency: MeCurrency,
    pub timezone: Option<String>,
    pub joined: Option<String>,
}
#[derive(Deserialize, Serialize, Debug, Clone)]
pub struct MeCurrency {
    pub main: String,
}
#[derive(Deserialize, Serialize, Debug, Clone)]
pub struct Code {
    pub code: String,
}
#[derive(Deserialize, Serialize, Debug, Clone)]
pub struct Account {
    pub id: String,
    pub name: String,
    #[serde(default, deserialize_with = "override_name")]
    pub name_override: Option<String>,
    pub currency: Code,
    pub balance: Option<Box<RawValue>>,
    pub initial_balance: Option<Box<RawValue>>,
    pub limit: Option<Box<RawValue>>,
    pub status: Option<String>,
    pub order: Option<i32>,
    pub count: Option<i64>,
}
#[derive(Deserialize, Serialize, Debug, Clone)]
pub struct Category {
    pub id: String,
    pub name: String,
    #[serde(default, deserialize_with = "override_name")]
    pub name_override: Option<String>,
    pub r#type: String,
}
#[derive(Deserialize, Serialize, Debug, Clone)]
pub struct Tag {
    pub id: String,
    pub name: String,
    #[serde(default, deserialize_with = "override_name")]
    pub name_override: Option<String>,
}
#[derive(Deserialize, Serialize, Debug, Clone)]
pub struct Entry {
    pub id: String,
    pub amount: Box<RawValue>,
    pub currency: EntryCurrency,
    pub date: String,
    pub desc: Option<String>,
    pub account: String,
    pub category: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    pub transaction: Option<Txn>,
    pub location: Option<Location>,
    pub repeat: Option<Repeat>,
}
#[derive(Deserialize, Serialize, Debug, Clone)]
pub struct EntryCurrency {
    pub code: String,
    pub rate: Option<Box<RawValue>>,
    pub main_rate: Option<Box<RawValue>>,
}
#[derive(Deserialize, Serialize, Debug, Clone)]
pub struct Txn {
    pub id: Option<String>,
    pub account: String,
}
#[derive(Deserialize, Serialize, Debug, Clone)]
pub struct Location {
    pub latitude: Box<RawValue>,
    pub longitude: Box<RawValue>,
}
#[derive(Deserialize, Serialize, Debug, Clone)]
pub struct Repeat {
    pub template: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frequency: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interval: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<i64>,
}
#[derive(Deserialize, Serialize, Debug, Clone)]
pub struct Budget {
    pub id: String,
    #[serde(default)]
    pub name: String,
    pub limit: Option<Box<RawValue>>,
    pub r#type: Option<String>,
    pub rollover: Option<bool>,
    pub deleted: Option<bool>,
    pub currency: Option<Code>,
    pub recurrence: Option<BudgetRecurrence>,
    #[serde(default)]
    pub categories: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default, rename = "!categories")]
    pub not_categories: Vec<String>,
    #[serde(default, rename = "!tags")]
    pub not_tags: Vec<String>,
    #[serde(default)]
    pub accounts: Vec<String>,
}
#[derive(Deserialize, Serialize, Debug, Clone)]
pub struct BudgetRecurrence {
    pub frequency: Option<String>,
    pub interval: Option<i64>,
    pub start: Option<String>,
}
#[derive(Deserialize, Serialize, Debug, Clone)]
pub struct CategorySum {
    pub category: String,
    pub expenses: Option<SumCount>,
    pub incomes: Option<SumCount>,
}
#[derive(Deserialize, Serialize, Debug, Clone)]
pub struct SumCount {
    pub sum: Box<RawValue>,
    pub count: Option<i64>,
}

pub fn display_name(name: &str, name_override: Option<&str>) -> String {
    name_override
        .filter(|v| !v.trim().is_empty())
        .unwrap_or(name)
        .trim()
        .to_owned()
}

pub fn exact(raw: &RawValue) -> Option<Decimal> {
    let value = raw.get();
    let parsed = if value.contains(['e', 'E']) {
        Decimal::from_scientific(value).ok()
    } else {
        Decimal::from_str_exact(value).ok()
    }?;
    Some(parsed.normalize())
}
