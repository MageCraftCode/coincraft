//! Planning projection: per-month actual / planned / estimated flows and the
//! running balance. Pure over per-month aggregates so the arithmetic is unit-testable.

use chrono::{Months, NaiveDate};
use rust_decimal::{Decimal, RoundingStrategy};
use std::collections::BTreeMap;

/// Income = 0, expense = 1 (positive magnitudes, main currency).
pub const INCOME: usize = 0;
pub const EXPENSE: usize = 1;

#[derive(Default, Clone, Copy)]
pub struct Agg {
    /// Counted so far (`occurred_at <= now`).
    pub actual: [Decimal; 2],
    /// The part of `actual` that did not come from a recurrence rule (basis of the estimate).
    pub manual: [Decimal; 2],
    /// Future-dated entries plus rule occurrences not created yet.
    pub planned: [Decimal; 2],
    /// Planned transfers' net effect on the included accounts' balances (zero when both sides are included).
    pub transfer: Decimal,
    /// Net change of the included accounts' balances in the month (every entry kind, main currency).
    pub delta: Decimal,
}

#[derive(Default, Clone, Copy)]
pub struct Flow {
    pub actual: Decimal,
    pub planned: Decimal,
    pub estimated: Decimal,
}

pub struct Row {
    pub month: NaiveDate,
    pub flows: [Flow; 2],
    pub balance: Decimal,
}

fn money2(d: Decimal) -> Decimal {
    d.round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero)
}

pub fn add_months(d: NaiveDate, n: i32) -> Option<NaiveDate> {
    let m = Months::new(n.unsigned_abs());
    if n >= 0 {
        d.checked_add_months(m)
    } else {
        d.checked_sub_months(m)
    }
}

/// Rows for `window` (firsts of month, ascending). `balance` is the projected total balance at the
/// end of the month: `start_balance` is today's, so later months add their planned + estimated net
/// and earlier months take back what happened after them. The estimate is the mean of the 6
/// complete months before `current`; the current month only gets what the mean has not yet used.
pub fn project(
    window: &[NaiveDate],
    current: NaiveDate,
    start_balance: Decimal,
    agg: &BTreeMap<NaiveDate, Agg>,
    estimates: bool,
) -> Vec<Row> {
    let (Some(&first), Some(&last)) = (window.first(), window.last()) else {
        return vec![];
    };
    let get = |m: NaiveDate| agg.get(&m).copied().unwrap_or_default();
    let mean = |k: usize| {
        let sum: Decimal = (1..=6)
            .filter_map(|i| add_months(current, -i))
            .map(|m| get(m).manual[k])
            .sum();
        money2(sum / Decimal::from(6))
    };
    let est = |m: NaiveDate, k: usize| {
        if !estimates || m < current {
            Decimal::ZERO
        } else if m == current {
            (mean(k) - get(m).manual[k]).max(Decimal::ZERO)
        } else {
            mean(k)
        }
    };
    let flows = |m: NaiveDate| {
        let a = get(m);
        [INCOME, EXPENSE].map(|k| Flow {
            actual: a.actual[k],
            planned: if m < current {
                Decimal::ZERO
            } else {
                a.planned[k]
            },
            estimated: est(m, k),
        })
    };
    let net = |f: &Flow, g: &Flow, actual: bool| {
        let a = if actual {
            f.actual - g.actual
        } else {
            Decimal::ZERO
        };
        a + f.planned + f.estimated - g.planned - g.estimated
    };
    // Balance at the end of each month from min(first, current) to max(last, current).
    let mut balances = BTreeMap::new();
    let mut bal = start_balance;
    let mut m = current;
    while m <= last {
        let f = flows(m);
        // The current month's actual is already in today's balance.
        bal += net(&f[INCOME], &f[EXPENSE], false) + get(m).transfer;
        balances.insert(m, bal);
        let Some(n) = add_months(m, 1) else { break };
        m = n;
    }
    let mut bal = start_balance;
    let mut m = current;
    while m > first {
        // Month m's actual so far is in `bal`; stepping back removes it to land on the end of m-1.
        bal -= get(m).delta;
        let Some(p) = add_months(m, -1) else { break };
        balances.insert(p, bal);
        m = p;
    }
    window
        .iter()
        .map(|&month| Row {
            month,
            flows: flows(month),
            balance: balances.get(&month).copied().unwrap_or(start_balance),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> NaiveDate {
        s.parse().unwrap()
    }

    #[test]
    fn running_balance_and_estimate() {
        let cur = d("2026-11-01");
        let mut agg = BTreeMap::new();
        for m in [
            "2026-05-01",
            "2026-06-01",
            "2026-07-01",
            "2026-08-01",
            "2026-09-01",
            "2026-10-01",
        ] {
            agg.insert(
                d(m),
                Agg {
                    manual: [Decimal::ZERO, Decimal::from(600)],
                    actual: [Decimal::ZERO, Decimal::from(600)],
                    ..Agg::default()
                },
            );
        }
        agg.insert(
            cur,
            Agg {
                actual: [Decimal::ZERO, Decimal::from(100)],
                manual: [Decimal::ZERO, Decimal::from(100)],
                delta: Decimal::from(-100),
                planned: [Decimal::ZERO, Decimal::from(50)],
                ..Agg::default()
            },
        );
        let w = [d("2026-10-01"), cur, d("2026-12-01")];
        let r = project(&w, cur, Decimal::from(1000), &agg, true);
        // Oct end = today + Oct's... Nov's actual taken back: 1000 + 100
        assert_eq!(r[0].balance, Decimal::from(1100));
        // Nov: planned 50 + estimate 600-100=500 still to spend
        assert_eq!(r[1].flows[EXPENSE].estimated, Decimal::from(500));
        assert_eq!(r[1].balance, Decimal::from(450));
        assert_eq!(r[2].balance, Decimal::from(-150));
        let off = project(&w, cur, Decimal::from(1000), &agg, false);
        assert_eq!(off[2].balance, Decimal::from(950));
    }
}
