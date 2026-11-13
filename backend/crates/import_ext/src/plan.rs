use crate::source::{Entry, Tag, display_name, exact};
use chrono::{DateTime, Datelike, NaiveDate, TimeZone, Utc};
use chrono_tz::Tz;
use rust_decimal::{Decimal, RoundingStrategy};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Expense,
    Income,
    Transfer,
    Adjustment,
}
impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Expense => "expense",
            Self::Income => "income",
            Self::Transfer => "transfer",
            Self::Adjustment => "adjustment",
        }
    }
}
#[derive(Debug, Clone, Default)]
pub struct MarkerTags {
    pub unreviewed: Vec<String>,
    pub guessed: Vec<String>,
}
pub fn marker_tags(tags: &[Tag]) -> MarkerTags {
    let mut found = MarkerTags::default();
    for tag in tags {
        match display_name(&tag.name, tag.name_override.as_deref())
            .to_lowercase()
            .as_str()
        {
            "auto-unreviewed" => found.unreviewed.push(tag.id.clone()),
            "auto-guessed" => found.guessed.push(tag.id.clone()),
            _ => {}
        }
    }
    found
}
pub fn split_marker(desc: &str) -> (String, Option<String>) {
    let trimmed = desc.trim();
    if trimmed.len() >= 11 && trimmed.ends_with(']') {
        let start = trimmed.len() - 11;
        let marker = &trimmed[start..];
        if marker.starts_with("[#")
            && marker[2..10]
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return (
                trimmed[..start].trim_end().to_owned(),
                Some(marker[2..10].to_owned()),
            );
        }
    }
    (trimmed.to_owned(), None)
}
pub fn local_noon(date: NaiveDate, tz: &str) -> DateTime<Utc> {
    let zone = tz.parse::<Tz>().unwrap_or(chrono_tz::America::Costa_Rica);
    let local = date.and_hms_opt(12, 0, 0);
    match local.and_then(|v| zone.from_local_datetime(&v).single()) {
        Some(v) => v.with_timezone(&Utc),
        None => Utc.from_utc_datetime(&date.and_hms_opt(12, 0, 0).unwrap_or_default()),
    }
}
#[derive(Debug, Clone, PartialEq)]
pub struct Planned {
    pub source_id: String,
    pub account: String,
    pub kind: Kind,
    pub amount: Decimal,
    pub date: NaiveDate,
    pub description: String,
    pub truncated: bool,
    pub external_ref: Option<String>,
    pub review_state: &'static str,
    pub category: Option<String>,
    pub tags: Vec<String>,
    pub pair: Option<String>,
    pub location: Option<(Decimal, Decimal)>,
    pub crc_per_usd: Option<Decimal>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Skip {
    Template,
    Future,
    ZeroAmount,
    BadAmount,
    BadDate,
}
impl Skip {
    pub fn code(self) -> &'static str {
        match self {
            Self::Template => "template",
            Self::Future => "future",
            Self::ZeroAmount => "zero_amount",
            Self::BadAmount => "bad_amount",
            Self::BadDate => "bad_date",
        }
    }
}
pub fn plan_entry(
    e: &Entry,
    account_currency: &str,
    main: &str,
    today: NaiveDate,
    m: &MarkerTags,
) -> Result<Planned, Skip> {
    if e.repeat.as_ref().and_then(|r| r.template) == Some(true) || e.id.ends_with('T') {
        return Err(Skip::Template);
    }
    if e.date.len() != 10
        || e.date.as_bytes().get(4) != Some(&b'-')
        || e.date.as_bytes().get(7) != Some(&b'-')
    {
        return Err(Skip::BadDate);
    }
    let date = NaiveDate::parse_from_str(&e.date, "%Y-%m-%d").map_err(|_| Skip::BadDate)?;
    if date > today {
        return Err(Skip::Future);
    }
    let mut amount = exact(&e.amount).ok_or(Skip::BadAmount)?;
    if e.currency.code != account_currency {
        amount = amount
            // the source's `rate` is entry-currency units per 1 account-currency unit
            .checked_div(
                exact(e.currency.rate.as_deref().ok_or(Skip::BadAmount)?).ok_or(Skip::BadAmount)?,
            )
            .ok_or(Skip::BadAmount)?
            .round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero)
            .normalize();
    }
    if amount.scale() > 4 || amount.abs() >= Decimal::from(1_000_000_000_000_000_i64) {
        return Err(Skip::BadAmount);
    }
    let transfer = e.transaction.is_some();
    if amount.is_zero() && !transfer {
        return Err(Skip::ZeroAmount);
    }
    let (kind, pair, category) = if let Some(txn) = &e.transaction {
        (Kind::Transfer, txn.id.clone(), None)
    } else if e.category.as_deref() == Some("reconciliation") {
        (Kind::Adjustment, None, None)
    } else if amount.is_sign_negative() {
        (Kind::Expense, None, e.category.clone())
    } else {
        (Kind::Income, None, e.category.clone())
    };
    let review_state = if e.tags.iter().any(|v| m.unreviewed.contains(v)) {
        "unreviewed"
    } else if e.tags.iter().any(|v| m.guessed.contains(v)) {
        "guessed"
    } else {
        "none"
    };
    let tags = e
        .tags
        .iter()
        .filter(|v| !m.unreviewed.contains(v) && !m.guessed.contains(v))
        .cloned()
        .collect();
    let (mut description, external_ref) = split_marker(e.desc.as_deref().unwrap_or(""));
    let truncated = description.chars().count() > 500;
    if truncated {
        description = description.chars().take(500).collect();
    }
    let location = e.location.as_ref().and_then(|v| {
        let lat = exact(&v.latitude)?.round_dp(6);
        let lon = exact(&v.longitude)?.round_dp(6);
        ((lat.abs() <= Decimal::from(90)) && (lon.abs() <= Decimal::from(180)))
            .then_some((lat, lon))
    });
    let crc_per_usd = e
        .currency
        .main_rate
        .as_deref()
        .and_then(exact)
        .filter(|v| *v > Decimal::ZERO)
        .and_then(|rate| match (e.currency.code.as_str(), main) {
            // `main_rate` is entry-currency units per 1 main-currency unit
            ("USD", "CRC") => Decimal::ONE.checked_div(rate).map(|v| v.round_dp(8)),
            ("CRC", "USD") => Some(rate),
            _ => None,
        });
    Ok(Planned {
        source_id: e.id.clone(),
        account: e.account.clone(),
        kind,
        amount,
        date,
        description,
        truncated,
        external_ref,
        review_state,
        category,
        tags,
        pair,
        location,
        crc_per_usd,
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlannedBudget {
    pub source_id: String,
    pub name: String,
    pub limit: Decimal,
    pub carry: bool,
    pub start_month: NaiveDate,
    pub category: String,
    pub accounts: Vec<String>,
}

/// Source budget id `<n>-<iteration>` -> the series id `<n>`.
pub fn series_id(id: &str) -> &str {
    id.split('-').next().unwrap_or(id)
}

/// Only what CoinCraft budgets can express: regular, monthly, one category, main currency.
/// The Err code is the reason shown in the import report.
pub fn plan_budget(b: &crate::source::Budget, main: &str) -> Result<PlannedBudget, &'static str> {
    if b.deleted == Some(true) {
        return Err("deleted");
    }
    if b.name.trim().is_empty() {
        return Err("bad_name");
    }
    if b.r#type.as_deref().unwrap_or("regular") != "regular" {
        return Err("unsupported_type");
    }
    let rec = b.recurrence.as_ref();
    if rec.and_then(|r| r.frequency.as_deref()) != Some("monthly")
        || rec.and_then(|r| r.interval).unwrap_or(1) != 1
    {
        return Err("not_monthly");
    }
    if !b.tags.is_empty() || !b.not_tags.is_empty() || !b.not_categories.is_empty() {
        return Err("tag_based");
    }
    let [category] = b.categories.as_slice() else {
        return Err(if b.categories.is_empty() {
            "no_category"
        } else {
            "multi_category"
        });
    };
    if b.currency.as_ref().is_some_and(|c| c.code != main) {
        return Err("other_currency");
    }
    let limit = b.limit.as_deref().and_then(exact).ok_or("bad_limit")?;
    if limit.is_sign_negative()
        || limit.scale() > 4
        || limit >= Decimal::from(1_000_000_000_000_000_i64)
    {
        return Err("bad_limit");
    }
    let start_month = rec
        .and_then(|r| r.start.as_deref())
        .and_then(|s| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
        .and_then(|d| d.with_day(1))
        .ok_or("bad_date")?;
    Ok(PlannedBudget {
        source_id: series_id(&b.id).to_owned(),
        name: b.name.trim().chars().take(100).collect(),
        limit,
        carry: b.rollover.unwrap_or(false),
        start_month,
        category: category.clone(),
        accounts: b.accounts.clone(),
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlannedRule {
    pub source_id: String,
    pub account: String,
    pub kind: Kind,
    /// Positive; the kind carries the sign.
    pub amount: Decimal,
    pub category: Option<String>,
    pub tags: Vec<String>,
    pub description: String,
    pub freq: &'static str,
    pub interval: i32,
    pub anchor: NaiveDate,
}

/// A recurring template (`repeat.template`) as a rule. Err = reason shown in the report.
pub fn plan_rule(e: &Entry, account_currency: &str) -> Result<PlannedRule, &'static str> {
    let rep = e.repeat.as_ref();
    if e.transaction.is_some() {
        return Err("transfer");
    }
    let freq = match rep.and_then(|r| r.frequency.as_deref()) {
        Some("monthly") => "monthly",
        Some("weekly") => "weekly",
        Some("yearly") => "yearly",
        _ => return Err("unsupported_frequency"),
    };
    if rep.and_then(|r| r.count).is_some() {
        return Err("limited_count");
    }
    let interval = i32::try_from(rep.and_then(|r| r.interval).unwrap_or(1))
        .ok()
        .filter(|n| *n >= 1)
        .ok_or("bad_interval")?;
    if e.currency.code != account_currency {
        return Err("currency_mismatch");
    }
    let amount = exact(&e.amount).ok_or("bad_amount")?;
    if amount.is_zero()
        || amount.scale() > 4
        || amount.abs() >= Decimal::from(1_000_000_000_000_000_i64)
    {
        return Err("bad_amount");
    }
    let date = rep.and_then(|r| r.start.as_deref()).unwrap_or(&e.date);
    let anchor = NaiveDate::parse_from_str(date, "%Y-%m-%d").map_err(|_| "bad_date")?;
    let kind = if e.category.as_deref() == Some("reconciliation") {
        return Err("reconciliation");
    } else if amount.is_sign_negative() {
        Kind::Expense
    } else {
        Kind::Income
    };
    Ok(PlannedRule {
        source_id: e.id.clone(),
        account: e.account.clone(),
        kind,
        amount: amount.abs(),
        category: e.category.clone(),
        tags: e.tags.clone(),
        description: e
            .desc
            .as_deref()
            .unwrap_or("")
            .trim()
            .chars()
            .take(500)
            .collect(),
        freq,
        interval,
        anchor,
    })
}
