//! Budget math: month states with carry-over, and what a budget spent. Pure, so the
//! chain is unit-tested; the routes and the notify tick feed it.

use crate::{
    period::label_of,
    sharing::ViewEntry,
    summary::{Count, count},
};
use rust_decimal::Decimal;
use std::collections::BTreeMap;
use time::{Date, OffsetDateTime};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq)]
pub struct MonthState {
    /// First of the month the period is named after.
    pub month: Date,
    pub limit: Decimal,
    pub carry: Decimal,
    /// `limit + carry`.
    pub available: Decimal,
    pub spent: Decimal,
    /// `available - spent`, signed.
    pub left: Decimal,
}

/// Month states from `start` to `until` (first days, inclusive). The limit of a month is the one
/// with the latest `from_month` at or before it (0 before the first), so editing a limit keeps
/// past months; `carry_on` is versioned the same way (off before its first row). Carry: 0 in the
/// first month, else the previous `left` (signed) when carry is on for that month, where an
/// override replaces it (with carry off an override is ignored). A month is the financial period
/// it labels (starting on `start_day`); `spent` rows are `(any day of the period, amount)` and add up.
pub fn chain(
    limits: &[(Date, Decimal)],
    overrides: &[(Date, Decimal)],
    spent: &[(Date, Decimal)],
    carry_on: &[(Date, bool)],
    start: Date,
    until: Date,
    start_day: u32,
) -> Vec<MonthState> {
    chain_in(
        limits, overrides, spent, carry_on, start, until, start_day, None,
    )
}

/// `chain` over only the months in `only` (all when None): carry flows from one listed month to the
/// next listed one, skipping the months in between.
#[allow(clippy::too_many_arguments)]
pub fn chain_in(
    limits: &[(Date, Decimal)],
    overrides: &[(Date, Decimal)],
    spent: &[(Date, Decimal)],
    carry_on: &[(Date, bool)],
    start: Date,
    until: Date,
    start_day: u32,
    only: Option<&[Date]>,
) -> Vec<MonthState> {
    let mut out: Vec<MonthState> = Vec::new();
    let mut month = start;
    while month <= until {
        if only.is_some_and(|o| !o.contains(&month)) {
            let Some(next) = crate::tz::add_months(month, 1) else {
                break;
            };
            month = next;
            continue;
        }
        let limit = limits
            .iter()
            .filter(|(from, _)| *from <= month)
            .max_by_key(|(from, _)| *from)
            .map_or(Decimal::ZERO, |(_, a)| *a);
        let on = carry_on
            .iter()
            .filter(|(from, _)| *from <= month)
            .max_by_key(|(from, _)| *from)
            .is_some_and(|(_, on)| *on);
        let computed = match out.last() {
            Some(prev) => prev.left,
            None => Decimal::ZERO,
        };
        let carry = match overrides.iter().find(|(m, _)| *m == month) {
            _ if !on => Decimal::ZERO,
            Some((_, a)) => *a,
            None => computed,
        };
        let spent = spent
            .iter()
            .filter(|(d, _)| label_of(*d, start_day) == month)
            .map(|(_, a)| *a)
            .sum::<Decimal>();
        let available = limit + carry;
        out.push(MonthState {
            month,
            limit,
            carry,
            available,
            spent,
            left: available - spent,
        });
        let Some(next) = crate::tz::add_months(month, 1) else {
            break;
        };
        month = next;
    }
    out
}

/// When a budget applies. `Months` holds first-of-month labels of financial periods, sorted.
#[derive(Debug, Clone, PartialEq)]
pub enum Period {
    Every,
    /// Inclusive local dates, independent of the financial month start day.
    Range {
        from: Date,
        to: Date,
    },
    Months(Vec<Date>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Active,
    Upcoming,
    Ended,
    /// Months mode, between two chosen months.
    Between,
}

impl Period {
    /// Where the period stands in the financial month labelled `view`, and the date that names it:
    /// the start of an upcoming period, the end of an ended one, the next chosen month when between.
    /// `start` is the budget's first month (only `Every` uses it).
    pub fn phase(&self, view: Date, start: Date, start_day: u32) -> (Phase, Option<Date>) {
        match self {
            Period::Every if view < start => (Phase::Upcoming, Some(start)),
            Period::Every => (Phase::Active, None),
            Period::Range { from, to } => {
                let Some((vs, ve)) =
                    crate::period::period_bounds(view.year(), view.month() as u32, start_day)
                else {
                    return (Phase::Active, None);
                };
                if *from >= ve {
                    (Phase::Upcoming, Some(*from))
                } else if *to < vs {
                    (Phase::Ended, Some(*to))
                } else {
                    (Phase::Active, None)
                }
            }
            Period::Months(ms) => {
                if ms.contains(&view) {
                    return (Phase::Active, None);
                }
                let next = ms.iter().find(|m| **m > view).copied();
                match (next, ms.iter().rfind(|m| **m < view)) {
                    (Some(n), Some(_)) => (Phase::Between, Some(n)),
                    (Some(n), None) => (Phase::Upcoming, Some(n)),
                    (None, last) => (Phase::Ended, last.copied()),
                }
            }
        }
    }

    /// Whether the budget adds to the overall total of the financial month labelled `view`: a range
    /// only in the month holding its last day, so one that crosses months is never counted twice.
    pub fn counts_in_total(&self, view: Date, start: Date, start_day: u32) -> bool {
        if self.phase(view, start, start_day).0 != Phase::Active {
            return false;
        }
        match self {
            Period::Range { to, .. } => crate::period::label_of(*to, start_day) == view,
            _ => true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Ok,
    /// At least 80 %.
    Warn,
    /// More than 100 %.
    Over,
}

impl MonthState {
    pub fn level(&self) -> Level {
        if self.spent > self.available {
            Level::Over
        } else if self.spent > Decimal::ZERO
            && self.spent * Decimal::from(5) >= self.available * Decimal::from(4)
        {
            Level::Warn
        } else {
            Level::Ok
        }
    }

    /// Whole percent of `available` spent, rounded down; 100 when nothing is available but
    /// something was spent.
    pub fn percent(&self) -> i64 {
        use rust_decimal::prelude::ToPrimitive;
        if self.available <= Decimal::ZERO {
            return if self.spent > Decimal::ZERO { 100 } else { 0 };
        }
        (self.spent * Decimal::from(100) / self.available)
            .floor()
            .to_i64()
            .unwrap_or(i64::MAX)
    }

    /// The month's spending reached `pct` (80 or 100) % of what is available.
    pub fn reached(&self, pct: i64) -> bool {
        self.spent > Decimal::ZERO
            && self.spent * Decimal::from(100) >= self.available * Decimal::from(pct)
    }
}

// shortcut: entries without an FX rate (Count::MissingRate) are left out, unflagged like a new account's; expose a count if it matters.
/// The one rule for what a budget counts: expenses of `category` (the viewer's id, as shown on the
/// entry) in `accounts` (all when None), counted exactly like Resumen. Yields the entry, its local
/// day and its positive amount in the viewer's main currency.
pub fn counted<'a>(
    entries: &'a [ViewEntry],
    category: Uuid,
    accounts: Option<&'a [Uuid]>,
    zone: &'a crate::tz::Tz,
    now: OffsetDateTime,
    include_planned: bool,
) -> impl Iterator<Item = (&'a ViewEntry, Date, Decimal)> + 'a {
    entries.iter().filter_map(move |e| {
        if e.category.as_ref().map(|c| c.id) != Some(category)
            || accounts.is_some_and(|a| !a.contains(&e.account_id))
        {
            return None;
        }
        match count(e, zone, now, include_planned) {
            Count::Counted {
                day,
                expense: true,
                amount,
            } => Some((e, day, amount)),
            _ => None,
        }
    })
}

/// What a budget spent per local day: `counted`, added up.
pub fn spent_by_day(
    entries: &[ViewEntry],
    category: Uuid,
    accounts: Option<&[Uuid]>,
    zone: &crate::tz::Tz,
    now: OffsetDateTime,
    include_planned: bool,
) -> Vec<(Date, Decimal)> {
    let mut days: BTreeMap<Date, Decimal> = BTreeMap::new();
    for (_, day, amount) in counted(entries, category, accounts, zone, now, include_planned) {
        *days.entry(day).or_default() += amount;
    }
    days.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(s: &str) -> Date {
        crate::testutil::day(&format!("{s}-01"))
    }
    fn on(from: &str, v: bool) -> Vec<(Date, bool)> {
        vec![(m(from), v)]
    }
    fn d(n: i64) -> Decimal {
        Decimal::from(n)
    }

    #[test]
    fn chain_skips_unlisted_months_and_carries_across_them() {
        let c = chain_in(
            &[(m("2026-01"), d(100))],
            &[],
            &[(m("2026-01"), d(30)), (m("2026-02"), d(99))],
            &on("2026-01", true),
            m("2026-01"),
            m("2026-04"),
            1,
            Some(&[m("2026-01"), m("2026-04")]),
        );
        assert_eq!(c.len(), 2);
        assert_eq!(
            (c[1].month, c[1].carry, c[1].spent),
            (m("2026-04"), d(70), d(0))
        );
    }

    #[test]
    fn range_phase_and_the_month_it_counts_in() {
        let day = |s: &str| crate::testutil::day(s);
        let r = Period::Range {
            from: day("2026-11-15"),
            to: day("2027-01-15"),
        };
        let s = m("2026-11");
        assert_eq!(
            r.phase(m("2026-10"), s, 1),
            (Phase::Upcoming, Some(day("2026-11-15")))
        );
        assert_eq!(r.phase(m("2026-12"), s, 1).0, Phase::Active);
        assert_eq!(
            r.phase(m("2027-02"), s, 1),
            (Phase::Ended, Some(day("2027-01-15")))
        );
        assert!(!r.counts_in_total(m("2026-11"), s, 1));
        assert!(!r.counts_in_total(m("2026-12"), s, 1));
        assert!(r.counts_in_total(m("2027-01"), s, 1));
        // from the 20th, 15 Jan still belongs to the period labelled December
        assert!(r.counts_in_total(m("2026-12"), s, 20));
    }

    #[test]
    fn months_phase() {
        let p = Period::Months(vec![m("2026-01"), m("2026-04")]);
        let s = m("2026-01");
        assert_eq!(
            p.phase(m("2025-12"), s, 1),
            (Phase::Upcoming, Some(m("2026-01")))
        );
        assert_eq!(p.phase(m("2026-04"), s, 1).0, Phase::Active);
        assert_eq!(
            p.phase(m("2026-02"), s, 1),
            (Phase::Between, Some(m("2026-04")))
        );
        assert_eq!(
            p.phase(m("2026-05"), s, 1),
            (Phase::Ended, Some(m("2026-04")))
        );
        assert!(!p.counts_in_total(m("2026-02"), s, 1));
        assert_eq!(Period::Every.phase(m("2025-12"), s, 1).0, Phase::Upcoming);
    }

    #[test]
    fn leftover_adds() {
        let c = chain(
            &[(m("2026-01"), d(100))],
            &[],
            &[(m("2026-01"), d(30))],
            &on("2026-01", true),
            m("2026-01"),
            m("2026-02"),
            1,
        );
        assert_eq!((c[0].carry, c[0].left), (d(0), d(70)));
        assert_eq!(
            (c[1].carry, c[1].available, c[1].left),
            (d(70), d(170), d(170))
        );
    }

    #[test]
    fn overspend_subtracts() {
        let c = chain(
            &[(m("2026-01"), d(100))],
            &[],
            &[(m("2026-01"), d(130))],
            &on("2026-01", true),
            m("2026-01"),
            m("2026-02"),
            1,
        );
        assert_eq!(
            (c[0].left, c[1].carry, c[1].available),
            (d(-30), d(-30), d(70))
        );
    }

    #[test]
    fn carry_off_resets() {
        let c = chain(
            &[(m("2026-01"), d(100))],
            &[],
            &[(m("2026-01"), d(30))],
            &on("2026-01", false),
            m("2026-01"),
            m("2026-02"),
            1,
        );
        assert_eq!((c[1].carry, c[1].available), (d(0), d(100)));
    }

    #[test]
    fn override_replaces_and_feeds_the_next_month() {
        let c = chain(
            &[(m("2026-01"), d(100))],
            &[(m("2026-02"), d(500))],
            &[(m("2026-01"), d(30)), (m("2026-02"), d(50))],
            &on("2026-01", true),
            m("2026-01"),
            m("2026-03"),
            1,
        );
        assert_eq!((c[1].carry, c[1].left), (d(500), d(550)));
        assert_eq!(c[2].carry, d(550));
    }

    #[test]
    fn limit_edit_keeps_past_months() {
        let limits = [(m("2026-01"), d(100)), (m("2026-03"), d(200))];
        let spent = [
            (m("2026-01"), d(100)),
            (m("2026-02"), d(100)),
            (m("2026-03"), d(50)),
        ];
        let c = chain(
            &limits,
            &[],
            &spent,
            &on("2026-01", true),
            m("2026-01"),
            m("2026-03"),
            1,
        );
        assert_eq!(
            c.iter().map(|s| s.limit).collect::<Vec<_>>(),
            [d(100), d(100), d(200)]
        );
        assert_eq!((c[2].carry, c[2].left), (d(0), d(150)));
    }

    #[test]
    fn carry_switched_on_mid_history_carries_only_from_then() {
        // limit 2000, 500 spent in Jan-Oct, carry off until Nov: Nov carries Oct's 1500 alone
        let spent: Vec<_> = (1..=10)
            .map(|i| (m(&format!("2026-{i:02}")), d(500)))
            .collect();
        let versions = [(m("2026-01"), false), (m("2026-11"), true)];
        let c = chain(
            &[(m("2026-01"), d(2000))],
            &[],
            &spent,
            &versions,
            m("2026-01"),
            m("2026-12"),
            1,
        );
        assert_eq!((c[9].carry, c[9].left), (d(0), d(1500)));
        assert_eq!((c[10].carry, c[10].left), (d(1500), d(3500)));
        assert_eq!(c[11].carry, d(3500));
    }

    #[test]
    fn override_is_ignored_while_carry_is_off() {
        let c = chain(
            &[(m("2026-01"), d(100))],
            &[(m("2026-02"), d(500))],
            &[],
            &on("2026-01", false),
            m("2026-01"),
            m("2026-02"),
            1,
        );
        assert_eq!(c[1].carry, d(0));
    }

    #[test]
    fn spent_rows_of_a_month_add_up_and_empty_range_is_empty() {
        let spent = [
            (m("2026-01"), d(10)),
            (crate::testutil::day("2026-01-31"), d(5)),
        ];
        let c = chain(
            &[(m("2026-01"), d(100))],
            &[],
            &spent,
            &on("2026-01", true),
            m("2026-01"),
            m("2026-01"),
            1,
        );
        assert_eq!(c[0].spent, d(15));
        assert!(
            chain(
                &[],
                &[],
                &[],
                &on("2026-01", true),
                m("2026-02"),
                m("2026-01"),
                1
            )
            .is_empty()
        );
    }

    #[test]
    fn financial_period_starting_on_the_15th_buckets_by_label() {
        let day = |s: &str| crate::testutil::day(s);
        // 20 Jan and 10 Feb are January's period, 15 Feb opens February's.
        let spent = [
            (day("2026-01-20"), d(10)),
            (day("2026-02-10"), d(5)),
            (day("2026-02-15"), d(7)),
        ];
        let c = chain(
            &[(m("2026-01"), d(100))],
            &[],
            &spent,
            &on("2026-01", true),
            m("2026-01"),
            m("2026-02"),
            15,
        );
        assert_eq!((c[0].spent, c[1].spent, c[1].carry), (d(15), d(7), d(85)));
    }

    #[test]
    fn levels_and_percent() {
        let s = |spent, available| MonthState {
            month: m("2026-01"),
            limit: d(available),
            carry: d(0),
            available: d(available),
            spent: d(spent),
            left: d(available - spent),
        };
        assert_eq!((s(79, 100).level(), s(79, 100).percent()), (Level::Ok, 79));
        assert_eq!(s(80, 100).level(), Level::Warn);
        assert_eq!(
            (s(100, 100).level(), s(100, 100).reached(100)),
            (Level::Warn, true)
        );
        assert_eq!(s(101, 100).level(), Level::Over);
        assert_eq!((s(5, 0).level(), s(5, 0).percent()), (Level::Over, 100));
        assert!(!s(0, 0).reached(80) && !s(79, 100).reached(80));
    }
}
