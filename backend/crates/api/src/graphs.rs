//! Gráficos: the Resumen counting rule (`summary::count`) grouped by category, tag and month.

use crate::tz::Tz;
use crate::{
    period::label_of,
    sharing::ViewEntry,
    summary::{Count, count},
};
use rust_decimal::Decimal;
use std::collections::HashMap;
use time::{Date, OffsetDateTime};
use uuid::Uuid;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Expense,
    Income,
}

pub struct CatSlice {
    pub id: Option<Uuid>,
    pub name: String,
    pub sum: Decimal,
    pub count: i64,
}

pub struct TagSum {
    pub id: Option<Uuid>,
    pub name: String,
    pub sum: Decimal,
    pub count: i64,
}

pub struct MonthSum {
    /// `YYYY-MM`.
    pub month: String,
    pub sum: Decimal,
}

pub struct Chart {
    pub total: Decimal,
    pub count: i64,
    pub days: i64,
    pub categories: Vec<CatSlice>,
    pub tags: Vec<TagSum>,
    pub months: Vec<MonthSum>,
    pub missing_rate: i64,
}

fn sorted<T>(m: HashMap<Option<Uuid>, T>, key: impl Fn(&T) -> (Decimal, &str)) -> Vec<T> {
    let mut v: Vec<T> = m.into_values().collect();
    v.sort_by(|a, b| {
        let (ka, kb) = (key(a), key(b));
        kb.0.cmp(&ka.0).then_with(|| ka.1.cmp(kb.1))
    });
    v
}

/// Slice id of transfers counted through an excluded account; the UI shows its own label.
pub const TRANSFERS_SLICE: Uuid = Uuid::nil();

/// The category an entry is charted under; such transfers get their own slice, not "uncategorized".
pub(crate) fn cat_key(e: &ViewEntry) -> Option<Uuid> {
    if e.pair_excluded {
        return Some(TRANSFERS_SLICE);
    }
    e.category.as_ref().map(|c| c.id)
}

/// `entries` must reach back to `months_from` (first day of a financial period); only
/// `[from, to)` local days feed the totals, categories and tags, while `months` (one row per
/// period, labelled `YYYY-MM` by its start month) runs from `months_from` to the period of the
/// last included day (`to` is exclusive), zeros included. `category` narrows
/// everything but `categories` to that category. Actual-only averages use elapsed days;
/// averages with planned amounts in the total use the full range.
#[allow(clippy::too_many_arguments)]
pub fn chart(
    entries: &[ViewEntry],
    kind: Kind,
    from: Date,
    to: Date,
    months_from: Date,
    today: Date,
    category: Option<Uuid>,
    tz: &str,
    start_day: u32,
    now: OffsetDateTime,
    include_planned: bool,
) -> Chart {
    let zone = Tz::parse_or_utc(tz);
    let last = to.previous_day().unwrap_or(to);
    let mut months: Vec<(String, Decimal)> = Vec::new();
    let mut m = label_of(months_from, start_day);
    while m <= label_of(last, start_day) {
        months.push((crate::dates::fmt_ym(m), Decimal::ZERO));
        let Some(next) = crate::tz::add_months(m, 1) else {
            break;
        };
        m = next;
    }
    let mut cats: HashMap<Option<Uuid>, CatSlice> = HashMap::new();
    let mut tags: HashMap<Option<Uuid>, TagSum> = HashMap::new();
    let (mut total, mut n, mut missing_rate) = (Decimal::ZERO, 0, 0);
    let mut has_planned = false;
    for e in entries {
        let (day, amount) = match count(e, &zone, now, include_planned) {
            Count::Skip => continue,
            Count::MissingRate => {
                let day = crate::tz::local_date(e.occurred_at, &zone);
                missing_rate += i64::from(day >= from && day < to);
                continue;
            }
            Count::Counted {
                day,
                expense,
                amount,
            } if expense == (kind == Kind::Expense) => (day, amount),
            Count::Counted { .. } => continue,
        };
        let id = cat_key(e);
        if day >= from && day < to {
            let c = cats.entry(id).or_insert_with(|| CatSlice {
                id,
                name: if e.pair_excluded {
                    "Transfers".into()
                } else {
                    e.category
                        .as_ref()
                        .map_or(String::new(), |c| c.name.clone())
                },
                sum: Decimal::ZERO,
                count: 0,
            });
            c.sum += amount;
            c.count += 1;
        }
        if category.is_some() && category != id {
            continue;
        }
        let key = crate::dates::fmt_ym(label_of(day, start_day));
        if let Some(row) = months.iter_mut().find(|r| r.0 == key) {
            row.1 += amount;
        }
        if day < from || day >= to {
            continue;
        }
        total += amount;
        n += 1;
        has_planned |= e.is_planned(now);
        let mut add_tag = |id, name: String| {
            let t = tags.entry(id).or_insert_with(|| TagSum {
                id,
                name,
                sum: Decimal::ZERO,
                count: 0,
            });
            t.sum += amount;
            t.count += 1;
        };
        if e.tags.is_empty() {
            add_tag(None, String::new());
        }
        for t in &e.tags {
            add_tag(Some(t.id), t.name.clone());
        }
    }
    let average_end = if has_planned {
        to
    } else {
        to.min(today.next_day().unwrap_or(today))
    };
    Chart {
        total,
        count: n,
        days: (average_end - from).whole_days().max(1),
        categories: sorted(cats, |c| (c.sum, &c.name)),
        tags: sorted(tags, |t| (t.sum, &t.name)),
        months: months
            .into_iter()
            .map(|(month, sum)| MonthSum { month, sum })
            .collect(),
        missing_rate,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Sort {
    Date,
    Description,
    Category,
    Tag,
    Amount,
}

pub struct Movements {
    /// Same total and count as `chart` for the same selection.
    pub total: Decimal,
    pub count: i64,
    /// Sorted, tags by name.
    pub rows: Vec<ViewEntry>,
}

/// The entries behind `chart` for the same range and selection, counted by the same rule;
/// `tag` narrows further to entries carrying that tag. Ties always break by date, newest first.
#[allow(clippy::too_many_arguments)]
pub fn movements(
    entries: Vec<ViewEntry>,
    kind: Kind,
    from: Date,
    to: Date,
    category: Option<Uuid>,
    tag: Option<Uuid>,
    sort: Sort,
    asc: bool,
    tz: &str,
    now: OffsetDateTime,
    include_planned: bool,
) -> Movements {
    let zone = Tz::parse_or_utc(tz);
    let mut rows: Vec<(ViewEntry, Decimal)> = Vec::new();
    for mut e in entries {
        let Count::Counted {
            day,
            expense,
            amount,
        } = count(&e, &zone, now, include_planned)
        else {
            continue;
        };
        if expense != (kind == Kind::Expense)
            || day < from
            || day >= to
            || (category.is_some() && category != cat_key(&e))
            || (tag.is_some_and(|t| !e.tags.iter().any(|x| x.id == t)))
        {
            continue;
        }
        e.tags.sort_by_key(|t| t.name.to_lowercase());
        rows.push((e, amount));
    }
    let total = rows.iter().map(|r| r.1).sum();
    let count = rows.len() as i64;
    let lower = |s: &str| s.to_lowercase();
    rows.sort_by(|(a, am), (b, bm)| {
        use std::cmp::Ordering::Equal;
        let by = |o: std::cmp::Ordering| if asc { o } else { o.reverse() };
        let main = match sort {
            Sort::Date => by(a.occurred_at.cmp(&b.occurred_at)),
            Sort::Amount => by(am.cmp(bm)),
            Sort::Description => by(lower(&a.description).cmp(&lower(&b.description))),
            Sort::Category => by(lower(a.category.as_ref().map_or("", |c| &c.name))
                .cmp(&lower(b.category.as_ref().map_or("", |c| &c.name)))),
            // Untagged entries sort last in either direction.
            Sort::Tag => match (a.tags.first(), b.tags.first()) {
                (Some(x), Some(y)) => by(lower(&x.name).cmp(&lower(&y.name))),
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, None) => Equal,
            },
        };
        main.then_with(|| b.occurred_at.cmp(&a.occurred_at))
    });
    Movements {
        total,
        count,
        rows: rows.into_iter().map(|r| r.0).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sharing::{ViewCategory, ViewTag};
    use time::OffsetDateTime;

    const TZ: &str = "America/Costa_Rica";
    const NOW: OffsetDateTime = time::PrimitiveDateTime::MAX.assume_utc();
    const AT: &str = "2026-10-05T12:00:00-06:00";

    fn dd(s: &str) -> Decimal {
        s.parse().unwrap()
    }
    fn d(s: &str) -> Date {
        crate::testutil::day(s)
    }
    fn id(n: u128) -> Uuid {
        Uuid::from_u128(n)
    }

    fn ve(kind: &str, amount: &str, at: &str, cat: Option<u128>, tags: &[u128]) -> ViewEntry {
        ViewEntry {
            id: Uuid::new_v4(),
            account_id: Uuid::nil(),
            kind: kind.into(),
            amount: dd(amount),
            currency: "CRC".into(),
            occurred_at: crate::testutil::at(at),
            time_known: true,
            description: String::new(),
            review_state: "none".into(),
            latitude: None,
            longitude: None,
            accuracy_m: None,
            fx_override: None,
            remind_at: None,
            amount_main: None,
            main_currency: "CRC".into(),
            transfer_pair_id: None,
            split_parent_id: None,
            is_split_parent: false,
            created_by_me: true,
            shared: false,
            one_sided_transfer: false,
            pair_excluded: false,
            source: None,
            original: None,
            installment: None,
            rule: None,
            projection: None,
            category: cat.map(|n| ViewCategory {
                id: id(n),
                name: format!("C{n}"),
                system: false,
                original: None,
                owner: None,
            }),
            tags: tags
                .iter()
                .map(|n| ViewTag {
                    id: id(*n),
                    name: format!("T{n}"),
                })
                .collect(),
        }
    }

    fn run(e: &[ViewEntry], category: Option<Uuid>) -> Chart {
        chart(
            e,
            Kind::Expense,
            d("2026-10-01"),
            d("2026-11-01"),
            d("2026-05-01"),
            d("2026-12-31"),
            category,
            TZ,
            1,
            NOW,
            false,
        )
    }

    #[test]
    fn chart_sums_by_category_and_rounds_per_entry() {
        let mut a = ve("expense", "-1", AT, Some(1), &[]);
        a.currency = "USD".into();
        a.amount_main = Some(dd("-10.005"));
        let b = ViewEntry {
            id: Uuid::new_v4(),
            ..a.clone()
        };
        let c = ve("expense", "-5", AT, Some(2), &[]);
        let ch = run(&[a, b, c], None);
        let got: Vec<_> = ch
            .categories
            .iter()
            .map(|c| (c.name.as_str(), c.sum, c.count))
            .collect();
        assert_eq!(got, [("C1", dd("20.02"), 2), ("C2", dd("5"), 1)]);
        assert_eq!((ch.total, ch.count), (dd("25.02"), 3));
    }

    #[test]
    fn chart_puts_pair_excluded_transfer_in_its_own_slice() {
        let mut t = ve("transfer", "-30", AT, None, &[]);
        t.pair_excluded = true;
        let u = ve("expense", "-5", AT, None, &[]);
        let ch = run(&[t, u], None);
        let got: Vec<_> = ch
            .categories
            .iter()
            .map(|c| (c.id, c.name.as_str(), c.sum))
            .collect();
        assert_eq!(
            got,
            [
                (Some(TRANSFERS_SLICE), "Transfers", dd("30")),
                (None, "", dd("5"))
            ]
        );
        assert_eq!(run(&[ve("transfer", "-30", AT, None, &[])], None).count, 0);
    }

    #[test]
    fn chart_tag_counts_entry_in_each_tag_and_untagged_row() {
        let e = [
            ve("expense", "-10", AT, Some(1), &[7, 8]),
            ve("expense", "-4", AT, Some(1), &[8]),
            ve("expense", "-3", AT, Some(1), &[]),
        ];
        let ch = run(&e, None);
        let got: Vec<_> = ch.tags.iter().map(|t| (t.id, t.sum, t.count)).collect();
        assert_eq!(
            got,
            [
                (Some(id(8)), dd("14"), 2),
                (Some(id(7)), dd("10"), 1),
                (None, dd("3"), 1)
            ]
        );
        assert_eq!(ch.total, dd("17"));
    }

    #[test]
    fn chart_selection_filters_tags_months_total() {
        let e = [
            ve("expense", "-10", AT, Some(1), &[7]),
            ve("expense", "-4", "2026-09-05T12:00:00-06:00", Some(1), &[7]),
            ve("expense", "-6", AT, Some(2), &[8]),
        ];
        let ch = run(&e, Some(id(1)));
        assert_eq!((ch.total, ch.count), (dd("10"), 1));
        assert_eq!(ch.categories.len(), 2);
        assert_eq!(ch.tags.len(), 1);
        let m: Vec<_> = ch.months.iter().map(|m| m.sum).collect();
        assert_eq!(m, [0, 0, 0, 0, 4, 10].map(Decimal::from));
    }

    #[test]
    fn chart_months_six_rows_with_zeros_and_2359_local_lands_in_its_month() {
        let ch = run(
            &[ve("expense", "-9", "2026-10-31T23:59:00-06:00", None, &[])],
            None,
        );
        let m: Vec<_> = ch.months.iter().map(|m| m.month.as_str()).collect();
        assert_eq!(
            m,
            [
                "2026-05", "2026-06", "2026-07", "2026-08", "2026-09", "2026-10"
            ]
        );
        assert_eq!(ch.months[5].sum, dd("9"));
        assert_eq!(ch.total, dd("9"));
    }

    #[test]
    fn chart_ignores_future_entry_until_its_date_passes() {
        let e = [ve(
            "expense",
            "-5",
            "2026-10-20T12:00:00-06:00",
            Some(1),
            &[],
        )];
        let at = |s: &str| crate::testutil::at(s);
        let run = |now| {
            chart(
                &e,
                Kind::Expense,
                d("2026-10-01"),
                d("2026-11-01"),
                d("2026-10-01"),
                d("2026-10-10"),
                None,
                TZ,
                1,
                now,
                false,
            )
            .total
        };
        assert_eq!(run(at("2026-10-10T00:00:00Z")), dd("0"));
        assert_eq!(run(at("2026-10-21T00:00:00Z")), dd("5"));
    }

    #[test]
    fn chart_months_are_financial_periods_starting_on_the_15th() {
        // 20 Oct and 10 Nov are October's period (15 Oct - 14 Nov); 10 Oct is September's.
        let e = [
            ve("expense", "-1", "2026-10-10T12:00:00-06:00", Some(1), &[]),
            ve("expense", "-10", "2026-10-20T12:00:00-06:00", Some(1), &[]),
            ve("expense", "-100", "2026-11-10T12:00:00-06:00", Some(1), &[]),
        ];
        let ch = chart(
            &e,
            Kind::Expense,
            d("2026-10-15"),
            d("2026-11-15"),
            d("2026-05-15"),
            d("2026-12-31"),
            None,
            TZ,
            15,
            NOW,
            false,
        );
        let m: Vec<_> = ch
            .months
            .iter()
            .map(|m| (m.month.as_str(), m.sum))
            .collect();
        assert_eq!(m.len(), 6);
        assert_eq!(m[0].0, "2026-05");
        assert_eq!((m[4], m[5]), (("2026-09", dd("1")), ("2026-10", dd("110"))));
        assert_eq!(ch.total, dd("110"));
    }

    #[test]
    fn chart_days_counts_so_far() {
        let args = |today: &str| {
            chart(
                &[],
                Kind::Expense,
                d("2026-10-01"),
                d("2026-11-01"),
                d("2026-05-01"),
                d(today),
                None,
                TZ,
                1,
                NOW,
                false,
            )
            .days
        };
        assert_eq!(args("2026-10-14"), 14);
        assert_eq!(args("2026-12-01"), 31);
        assert_eq!(args("2026-09-01"), 1);
    }

    #[test]
    fn chart_skips_adjustment_transfer_pair_split_parent_and_counts_missing_rate() {
        let mut parent = ve("expense", "-90", AT, None, &[]);
        parent.is_split_parent = true;
        let mut usd = ve("expense", "-1", AT, None, &[]);
        usd.currency = "USD".into();
        let e = [
            ve("transfer", "-50", AT, None, &[]),
            ve("transfer", "50", AT, None, &[]),
            ve("adjustment", "30", AT, None, &[]),
            ve("income", "70", AT, None, &[]),
            parent,
            usd,
            ve("expense", "-40", AT, None, &[]),
        ];
        let ch = run(&e, None);
        assert_eq!((ch.total, ch.count, ch.missing_rate), (dd("40"), 1, 1));
    }
}
