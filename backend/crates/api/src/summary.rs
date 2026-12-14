//! Totals of a date range in the viewer's main currency: what the Resumen
//! screen draws. Pure over `ViewEntry`s so the rules are unit-testable.

use crate::sharing::ViewEntry;
use crate::tz::{self, Tz};
use rust_decimal::{Decimal, RoundingStrategy};
use std::collections::{BTreeMap, HashMap};
use time::{Date, OffsetDateTime};
use uuid::Uuid;

#[derive(Debug, PartialEq)]
pub struct DaySum {
    pub date: Date,
    pub expenses: Decimal,
    pub incomes: Decimal,
    pub planned_expenses: Decimal,
    pub planned_incomes: Decimal,
}

#[derive(Debug, PartialEq)]
pub struct CatSum {
    pub id: Option<Uuid>,
    pub name: String,
    pub kind: &'static str,
    pub sum: Decimal,
    pub count: i64,
}

#[derive(Debug)]
pub struct Summary {
    pub expenses: Decimal,
    pub incomes: Decimal,
    pub days: Vec<DaySum>,
    pub categories: Vec<CatSum>,
    pub missing_rate: i64,
}

/// How one entry counts towards a total; the one rule behind Resumen and Gráficos.
#[derive(Debug, PartialEq)]
pub enum Count {
    Skip,
    MissingRate,
    Counted {
        day: Date,
        expense: bool,
        amount: Decimal,
    },
}

/// Two-sided transfers, adjustments and split parents are skipped (the parts count); a
/// one-sided transfer, or one whose other leg is in an excluded account, counts by its sign. `amount` is the positive magnitude in the main
/// currency, rounded to 2 dp per entry so a total equals the sum of its rows.
pub fn count(e: &ViewEntry, zone: &Tz, now: OffsetDateTime, include_planned: bool) -> Count {
    if e.is_planned(now) && !(include_planned && e.is_income_or_expense()) {
        return Count::Skip;
    }
    let expense = match e.kind.as_str() {
        "expense" => true,
        "income" => false,
        "transfer" if e.one_sided_transfer || e.pair_excluded => e.amount.is_sign_negative(),
        _ => return Count::Skip,
    };
    if e.is_split_parent {
        return Count::Skip;
    }
    let Some(main) = (if e.currency == e.main_currency {
        Some(e.amount)
    } else {
        e.amount_main
    }) else {
        return Count::MissingRate;
    };
    let main = main.round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero);
    Count::Counted {
        day: tz::local_date(e.occurred_at, zone),
        expense,
        amount: if expense { -main } else { main },
    }
}

/// `entries` within `[from, to)` local days of `tz`.
pub fn summarize(
    entries: &[ViewEntry],
    from: Date,
    to: Date,
    tz: &str,
    now: OffsetDateTime,
    include_planned: bool,
) -> Summary {
    let zone = Tz::parse_or_utc(tz);
    let mut days: BTreeMap<Date, DaySum> = std::iter::successors(Some(from), |d| d.next_day())
        .take_while(|d| *d < to)
        .map(|date| {
            (
                date,
                DaySum {
                    date,
                    expenses: Decimal::ZERO,
                    incomes: Decimal::ZERO,
                    planned_expenses: Decimal::ZERO,
                    planned_incomes: Decimal::ZERO,
                },
            )
        })
        .collect();
    let mut cats: HashMap<(Option<Uuid>, &'static str), CatSum> = HashMap::new();
    let (mut expenses, mut incomes) = (Decimal::ZERO, Decimal::ZERO);
    let mut missing_rate = 0;
    for e in entries {
        let (day, is_expense, mag) = match count(e, &zone, now, include_planned) {
            Count::Skip => continue,
            Count::MissingRate => {
                missing_rate += 1;
                continue;
            }
            Count::Counted {
                day,
                expense,
                amount,
            } => (day, expense, amount),
        };
        let Some(d) = days.get_mut(&day) else {
            continue;
        };
        let planned = e.is_planned(now);
        let kind = if is_expense { "expense" } else { "income" };
        if is_expense {
            d.expenses += mag;
            if planned {
                d.planned_expenses += mag;
            }
            expenses += mag;
        } else {
            d.incomes += mag;
            if planned {
                d.planned_incomes += mag;
            }
            incomes += mag;
        }
        let id = crate::graphs::cat_key(e);
        let c = cats.entry((id, kind)).or_insert_with(|| CatSum {
            id,
            name: if e.pair_excluded {
                "Transfers".into()
            } else {
                e.category
                    .as_ref()
                    .map_or(String::new(), |c| c.name.clone())
            },
            kind,
            sum: Decimal::ZERO,
            count: 0,
        });
        c.sum += mag;
        c.count += 1;
    }
    let mut categories: Vec<CatSum> = cats.into_values().collect();
    categories.sort_by(|a, b| b.sum.cmp(&a.sum).then_with(|| a.name.cmp(&b.name)));
    Summary {
        expenses,
        incomes,
        days: days.into_values().collect(),
        categories,
        missing_rate,
    }
}

/// Today's date in `tz`.
pub fn today(tz: &str, now: OffsetDateTime) -> Date {
    tz::local_date(now, &Tz::parse_or_utc(tz))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sharing::ViewCategory;
    use time::OffsetDateTime;

    fn ve(
        kind: &str,
        amount: Decimal,
        cur: &str,
        main: Option<Decimal>,
        at: &str,
        cat: Option<&str>,
    ) -> ViewEntry {
        ViewEntry {
            id: Uuid::new_v4(),
            account_id: Uuid::nil(),
            kind: kind.into(),
            amount,
            currency: cur.into(),
            occurred_at: crate::testutil::at(at),
            time_known: true,
            description: String::new(),
            review_state: "none".into(),
            latitude: None,
            longitude: None,
            accuracy_m: None,
            fx_override: None,
            remind_at: None,
            amount_main: main,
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
                id: Uuid::from_u128(u128::from(n.as_bytes()[0])),
                name: n.into(),
                system: false,
                original: None,
                owner: None,
            }),
            tags: vec![],
        }
    }

    const TZ: &str = "America/Costa_Rica";
    fn at(s: &str) -> OffsetDateTime {
        crate::testutil::at(s)
    }
    const NOW: OffsetDateTime = time::PrimitiveDateTime::MAX.assume_utc();
    fn dd(s: &str) -> Decimal {
        s.parse().unwrap()
    }
    fn d(s: &str) -> Date {
        crate::testutil::day(s)
    }
    fn exp(amount: Decimal, at: &str) -> ViewEntry {
        ve("expense", amount, "CRC", None, at, None)
    }

    #[test]
    fn late_evening_stays_on_local_day() {
        let e = [exp(dd("-100"), "2026-10-31T23:30:00-06:00")];
        let s = summarize(&e, d("2026-10-01"), d("2026-11-01"), TZ, NOW, false);
        let last = s.days.last().unwrap();
        assert_eq!((last.date, last.expenses), (d("2026-10-31"), dd("100")));
        assert_eq!(s.expenses, dd("100"));
        let nov = summarize(&e, d("2026-11-01"), d("2026-12-01"), TZ, NOW, false);
        assert_eq!(nov.expenses, dd("0"));
    }

    #[test]
    fn transfers_adjustments_split_parents_skipped() {
        let at = "2026-10-05T12:00:00-06:00";
        let mut parent = exp(dd("-90"), at);
        parent.is_split_parent = true;
        let e = [
            ve("transfer", dd("-50"), "CRC", None, at, None),
            ve("transfer", dd("50"), "CRC", None, at, None),
            ve("adjustment", dd("30"), "CRC", None, at, None),
            parent,
            exp(dd("-40"), at),
            exp(dd("-50"), at),
        ];
        let s = summarize(&e, d("2026-10-01"), d("2026-11-01"), TZ, NOW, false);
        assert_eq!((s.expenses, s.incomes), (dd("90"), dd("0")));
    }

    #[test]
    fn excluded_pair_transfer_gets_transfers_category() {
        let mut t = ve(
            "transfer",
            dd("-50"),
            "CRC",
            None,
            "2026-10-05T12:00:00-06:00",
            None,
        );
        t.pair_excluded = true;
        let s = summarize(&[t], d("2026-10-01"), d("2026-11-01"), TZ, NOW, false);
        let c = &s.categories[0];
        assert_eq!(
            (c.id, c.name.as_str()),
            (Some(crate::graphs::TRANSFERS_SLICE), "Transfers")
        );
    }

    #[test]
    fn day_incomes_group_by_local_day_and_skip_transfers() {
        let e = [
            ve(
                "income",
                dd("500"),
                "CRC",
                None,
                "2026-10-05T23:30:00-06:00",
                None,
            ),
            ve(
                "income",
                dd("200"),
                "CRC",
                None,
                "2026-10-05T08:00:00-06:00",
                None,
            ),
            ve(
                "transfer",
                dd("900"),
                "CRC",
                None,
                "2026-10-05T12:00:00-06:00",
                None,
            ),
            exp(dd("-40"), "2026-10-05T12:00:00-06:00"),
        ];
        let s = summarize(&e, d("2026-10-01"), d("2026-11-01"), TZ, NOW, false);
        let day = &s.days[4];
        assert_eq!(
            (day.date, day.incomes, day.expenses),
            (d("2026-10-05"), dd("700"), dd("40"))
        );
        assert_eq!(s.days.iter().map(|x| x.incomes).sum::<Decimal>(), dd("700"));
    }

    #[test]
    fn one_sided_transfer_counts_by_sign() {
        let mut t = ve(
            "transfer",
            dd("-20"),
            "CRC",
            None,
            "2026-10-05T12:00:00-06:00",
            None,
        );
        t.one_sided_transfer = true;
        let s = summarize(&[t], d("2026-10-01"), d("2026-11-01"), TZ, NOW, false);
        assert_eq!(s.expenses, dd("20"));
    }

    #[test]
    fn pair_excluded_transfer_counts_by_sign() {
        let at = "2026-10-05T12:00:00-06:00";
        let mut out = ve("transfer", dd("-20"), "CRC", None, at, None);
        let mut back = ve("transfer", dd("5"), "CRC", None, at, None);
        out.pair_excluded = true;
        back.pair_excluded = true;
        let s = summarize(
            &[out, back],
            d("2026-10-01"),
            d("2026-11-01"),
            TZ,
            NOW,
            false,
        );
        assert_eq!((s.expenses, s.incomes), (dd("20"), dd("5")));
    }

    #[test]
    fn converted_rounded_per_entry() {
        let at = "2026-10-05T12:00:00-06:00";
        let e = [
            ve("expense", dd("-1"), "USD", Some(dd("-10.005")), at, None),
            ve("expense", dd("-1"), "USD", Some(dd("-10.005")), at, None),
        ];
        let s = summarize(&e, d("2026-10-01"), d("2026-11-01"), TZ, NOW, false);
        assert_eq!(s.expenses, dd("20.02"));
    }

    #[test]
    fn missing_rate_counted() {
        let e = [ve(
            "expense",
            dd("-1"),
            "USD",
            None,
            "2026-10-05T12:00:00-06:00",
            None,
        )];
        let s = summarize(&e, d("2026-10-01"), d("2026-11-01"), TZ, NOW, false);
        assert_eq!((s.missing_rate, s.expenses), (1, dd("0")));
    }

    #[test]
    fn days_cover_range_with_zeros() {
        let s = summarize(&[], d("2026-10-01"), d("2026-11-01"), TZ, NOW, false);
        assert_eq!(s.days.len(), 31);
        assert_eq!(s.days[0].date, d("2026-10-01"));
    }

    #[test]
    fn categories_sorted_desc() {
        let at = "2026-10-05T12:00:00-06:00";
        let e = [
            ve("expense", dd("-30"), "CRC", None, at, Some("A")),
            ve("expense", dd("-20"), "CRC", None, at, Some("B")),
            ve("expense", dd("-30"), "CRC", None, at, Some("B")),
        ];
        let s = summarize(&e, d("2026-10-01"), d("2026-11-01"), TZ, NOW, false);
        let got: Vec<_> = s
            .categories
            .iter()
            .map(|c| (c.name.as_str(), c.sum, c.count))
            .collect();
        assert_eq!(got, [("B", dd("50"), 2), ("A", dd("30"), 1)]);
    }

    #[test]
    fn future_entry_is_planned_until_its_date_passes() {
        let e = [exp(dd("-100"), "2026-11-20T12:00:00-06:00")];
        let (from, to) = (d("2026-11-01"), d("2026-12-01"));
        let before = summarize(&e, from, to, TZ, at("2026-11-09T12:00:00Z"), false);
        assert_eq!(before.expenses, dd("0"));
        let after = summarize(&e, from, to, TZ, at("2026-11-21T00:00:00Z"), false);
        assert_eq!(after.expenses, dd("100"));
    }

    /// One data set through every total that takes the toggle: a past expense, a future expense and
    /// income, a rule occurrence already recorded plus the next one only as a preview, and a future
    /// transfer (never a total).
    #[test]
    fn planned_toggle_changes_every_total_the_same_way() {
        let now = at("2026-10-10T12:00:00-06:00");
        let mut recorded = ve(
            "expense",
            dd("-30"),
            "CRC",
            None,
            "2026-10-09T00:00:00-06:00",
            Some("A"),
        );
        recorded.rule = Some((Uuid::from_u128(7), d("2026-10-09")));
        let mut preview = ve(
            "expense",
            dd("-30"),
            "CRC",
            None,
            "2026-10-16T00:00:00-06:00",
            Some("A"),
        );
        preview.rule = Some((Uuid::from_u128(7), d("2026-10-16")));
        preview.projection = Some(crate::sharing::RuleProjection {
            freq: crate::recurrence::Freq::Weekly,
            variable: false,
        });
        let transfer = |amount: &str| {
            let mut t = ve(
                "transfer",
                dd(amount),
                "CRC",
                None,
                "2026-10-14T12:00:00-06:00",
                None,
            );
            t.transfer_pair_id = Some(Uuid::from_u128(9));
            t
        };
        let e = [
            ve(
                "expense",
                dd("-100"),
                "CRC",
                None,
                "2026-10-05T12:00:00-06:00",
                Some("A"),
            ),
            ve(
                "expense",
                dd("-200"),
                "CRC",
                None,
                "2026-10-15T12:00:00-06:00",
                Some("A"),
            ),
            ve(
                "income",
                dd("500"),
                "CRC",
                None,
                "2026-10-12T12:00:00-06:00",
                None,
            ),
            recorded,
            preview,
            transfer("-400"),
            transfer("400"),
        ];
        let (from, to) = (d("2026-10-01"), d("2026-11-01"));
        let a = Uuid::from_u128(u128::from(b'A'));
        let zone = Tz::parse_or_utc(TZ);
        // (include_planned, expenses, incomes, planned part of expenses)
        for (on, expenses, incomes, planned) in
            [(true, "360", "500", "230"), (false, "130", "0", "0")]
        {
            let s = summarize(&e, from, to, TZ, now, on);
            let planned_days: Decimal = s.days.iter().map(|x| x.planned_expenses).sum();
            assert_eq!(
                (s.expenses, s.incomes, planned_days),
                (dd(expenses), dd(incomes), dd(planned)),
                "summarize include_planned={on}"
            );
            let c = crate::graphs::chart(
                &e,
                crate::graphs::Kind::Expense,
                from,
                to,
                from,
                d("2026-10-10"),
                None,
                TZ,
                1,
                now,
                on,
            );
            assert_eq!(
                (c.total, c.count),
                (dd(expenses), if on { 4 } else { 2 }),
                "chart {on}"
            );
            let spent: Decimal = crate::budgets::spent_by_day(&e, a, None, &zone, now, on)
                .iter()
                .map(|x| x.1)
                .sum();
            assert_eq!(spent, dd(expenses), "spent_by_day {on}");
            // the rows a budget lists are the ones it sums
            let rows: Vec<_> = crate::budgets::counted(&e, a, None, &zone, now, on).collect();
            let listed: Decimal = rows.iter().map(|r| r.2).sum();
            assert_eq!(
                (listed, rows.len()),
                (dd(expenses), if on { 4 } else { 2 }),
                "counted {on}"
            );
        }
    }
}
