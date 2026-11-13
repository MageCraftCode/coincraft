use crate::parse::{Hint, Kind, ParsedTxn};
use chrono::{DateTime, Duration, Utc};
use chrono_tz::America::Costa_Rica;
use rust_decimal::Decimal;
use uuid::Uuid;

/// Input is scoped to one owner by the caller; this pure module cannot mix users.
#[derive(Clone, Debug, PartialEq)]
pub struct Msg {
    pub msgid: u64,
    pub txn: ParsedTxn,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccountRef {
    Mapped(Uuid),
    Unmapped,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Movement {
    Single {
        msgids: Vec<u64>,
        account: Uuid,
        txn: ParsedTxn,
    },
    Transfer {
        msgids: Vec<u64>,
        from: Uuid,
        to: Uuid,
        amount: Decimal,
        currency: String,
        occurred_at: DateTime<Utc>,
        merchant: String,
    },
    /// New mails of a movement already imported from `into_msgid`; the movement itself is unchanged.
    Merge { into_msgid: u64, msgids: Vec<u64> },
    /// New mails change the movements already imported from `entry_msgids` (e.g. Expense -> Transfer, or two
    /// entries that turn out to be one transfer). The caller replaces them only while every one of those entries
    /// is unreviewed and unedited, else flags "posible duplicado".
    Upgrade {
        entry_msgids: Vec<u64>,
        into: Box<Movement>,
    },
    /// `related` lists every mail of the cluster (new and recent) for the reasons that depend on other mails
    /// ("ambiguous_accounts"), so Review can show them together; empty otherwise.
    Waiting {
        msgid: u64,
        reason: &'static str,
        related: Vec<u64>,
    },
}

pub fn movement_key(txn: &ParsedTxn, msgid: u64) -> String {
    let hint = match &txn.hint {
        Hint::Card(v) => format!("card:{v}"),
        Hint::Account(v) => format!("account:{v}"),
        Hint::None => "none".into(),
    };
    let local_date = txn.occurred_at.with_timezone(&Costa_Rica).date_naive();
    let key = txn
        .txn_key
        .as_deref()
        .map_or_else(|| format!("x_gm_msgid:{msgid}"), str::to_owned);
    format!(
        "{}|{}|{:?}|{}|{}|{}|{}|{}",
        txn.bank, txn.template, txn.kind, hint, txn.amount, txn.currency, local_date, key
    )
}

/// Groups the mails of one movement and resolves each group to a movement.
///
/// `recent` are this owner's mails that already produced a movement, inside the window. A mail in both lists is
/// treated as recent (overlap rerun). Unmapped (or currency-mismatched) new mails are `Waiting` and link to nothing;
/// releasing them later means pairing them again as new.
///
/// Links: (1) same bare reference between SINPE/transfer notices; (2) a DAVIbank account alert and a DAVIbank
/// SINPE or card payment in the alert's direction; (3) a BAC transfer/SINPE out and a Promerica card payment on the same local day; (4) a DAVIbank card payment and the SINPE/transfer out that funds it, same local day. Every link needs
/// the same amount and currency inside the window; (2) to (4) have no reference, so they need exactly one
/// candidate on each side. Bare tails are never compared across banks. A cluster whose same-direction mails
/// map to different accounts is `Waiting` "ambiguous_accounts" for its new mails, never several entries.
/// `recent` must be the mails around the new mails' own times (a released Waiting mail may be old).
pub fn pair<F>(new: &[Msg], recent: &[Msg], map: F) -> Vec<Movement>
where
    F: Fn(&str, &Hint, &str) -> AccountRef,
{
    let recent = unique_msgids(recent.iter());
    let new = unique_msgids(
        new.iter()
            .filter(|msg| !recent.iter().any(|old| old.msgid == msg.msgid)),
    );
    let mut result = Vec::new();
    let mut pool = Vec::new();
    for msg in new {
        match map(&msg.txn.bank, &msg.txn.hint, msg.txn.currency) {
            AccountRef::Mapped(account) => pool.push(Member {
                msg,
                account,
                recent: false,
            }),
            AccountRef::Unmapped => result.push(Movement::Waiting {
                msgid: msg.msgid,
                reason: "Cuenta sin asignar",
                related: Vec::new(),
            }),
        }
    }
    for msg in recent {
        if let AccountRef::Mapped(account) = map(&msg.txn.bank, &msg.txn.hint, msg.txn.currency) {
            pool.push(Member {
                msg,
                account,
                recent: true,
            });
        }
    }
    let (links, mirrors) = links(&pool);
    for cluster in clusters(pool.len(), &links) {
        let fresh: Vec<u64> = cluster
            .iter()
            .filter(|&&i| !pool[i].recent)
            .map(|&i| pool[i].msg.msgid)
            .collect();
        if fresh.is_empty() {
            continue;
        }
        if let [i] = cluster[..]
            && mirrors.contains(&i)
        {
            result.push(Movement::Waiting {
                msgid: pool[i].msg.msgid,
                reason: "ambiguous_mirror",
                related: Vec::new(),
            });
            continue;
        }
        let Some(movement) = resolve(&pool, &cluster) else {
            let related: Vec<u64> = cluster.iter().map(|&i| pool[i].msg.msgid).collect();
            result.extend(fresh.into_iter().map(|msgid| Movement::Waiting {
                msgid,
                reason: "ambiguous_accounts",
                related: related.clone(),
            }));
            continue;
        };
        let old: Vec<usize> = cluster
            .iter()
            .copied()
            .filter(|&i| pool[i].recent)
            .collect();
        let Some(&first) = old.first() else {
            result.push(movement);
            continue;
        };
        // recent mails that link only through the new one were separate entries: never a plain Merge
        let old_links: Vec<_> = links
            .iter()
            .copied()
            .filter(|(a, b)| pool[*a].recent && pool[*b].recent && cluster.contains(a))
            .collect();
        let one_entry = clusters(pool.len(), &old_links)
            .iter()
            .filter(|c| c.iter().any(|i| old.contains(i)))
            .count()
            == 1;
        let unchanged = one_entry
            && resolve(&pool, &old)
                .is_some_and(|before| without_msgids(&before) == without_msgids(&movement));
        result.push(if unchanged {
            Movement::Merge {
                into_msgid: pool[first].msg.msgid,
                msgids: fresh,
            }
        } else {
            Movement::Upgrade {
                entry_msgids: old.iter().map(|&i| pool[i].msg.msgid).collect(),
                into: Box::new(movement),
            }
        });
    }
    result
}

struct Member<'a> {
    msg: &'a Msg,
    account: Uuid,
    recent: bool,
}

fn unique_msgids<'a>(messages: impl Iterator<Item = &'a Msg>) -> Vec<&'a Msg> {
    let mut unique: Vec<&Msg> = Vec::new();
    for message in messages {
        if !unique
            .iter()
            .any(|existing| existing.msgid == message.msgid)
        {
            unique.push(message);
        }
    }
    unique
}

/// Connected components of the links over `n` pool members, in pool order.
fn clusters(n: usize, links: &[(usize, usize)]) -> Vec<Vec<usize>> {
    let mut root: Vec<usize> = (0..n).collect();
    fn find(root: &mut [usize], mut i: usize) -> usize {
        while root[i] != i {
            root[i] = root[root[i]];
            i = root[i];
        }
        i
    }
    for &(a, b) in links {
        let (a, b) = (find(&mut root, a), find(&mut root, b));
        root[a.max(b)] = a.min(b);
    }
    let mut clusters: Vec<Vec<usize>> = Vec::new();
    let mut slot = vec![usize::MAX; n];
    for i in 0..n {
        let r = find(&mut root, i);
        if slot[r] == usize::MAX {
            slot[r] = clusters.len();
            clusters.push(Vec::new());
        }
        clusters[slot[r]].push(i);
    }
    clusters
}

/// Evidence-free links count only when they are the one candidate on both sides. Also returns the alerts left
/// unlinked although they have a candidate: they may mirror a booked movement, so they must not book their own.
fn links(pool: &[Member]) -> (Vec<(usize, usize)>, Vec<usize>) {
    let mut links = Vec::new();
    let weak: Vec<Vec<usize>> = (0..pool.len())
        .map(|i| {
            (0..pool.len())
                .filter(|&j| j != i && weak_link(pool[i].msg, pool[j].msg))
                .collect()
        })
        .collect();
    // a SINPE the bank itself labels "Pago de tarjeta por DTR" is the evidence it went to the paid card
    let funds: Vec<Vec<usize>> = (0..pool.len())
        .map(|i| {
            (0..pool.len())
                .filter(|&j| {
                    funds_payment(pool[i].msg, pool[j].msg)
                        || funds_payment(pool[j].msg, pool[i].msg)
                })
                .collect()
        })
        .collect();
    for i in 0..pool.len() {
        for j in i + 1..pool.len() {
            if reference_link(pool[i].msg, pool[j].msg)
                || (weak[i] == [j] && weak[j] == [i])
                || (funds[i] == [j] && funds[j] == [i])
            {
                links.push((i, j));
            }
        }
    }
    // an alert that fits the several mails of one already-linked movement (SINPE out + card payment) joins it
    let groups = clusters(pool.len(), &links);
    for i in 0..pool.len() {
        let unlinked = !links.iter().any(|&(a, b)| a == i || b == i);
        let one_group = weak[i].iter().all(|j| {
            groups
                .iter()
                .any(|g| g.contains(j) && g.contains(&weak[i][0]))
        });
        if is_alert(pool[i].msg) && unlinked && weak[i].len() > 1 && one_group {
            links.push((i, weak[i][0]));
        }
    }
    let mirrors = (0..pool.len())
        .filter(|&i| {
            (is_alert(pool[i].msg) && !weak[i].is_empty())
                || (pool[i].msg.txn.template == "davibank.card_payment"
                    && pool.iter().any(|o| funds_candidate(o.msg, pool[i].msg)))
        })
        .filter(|&i| !links.iter().any(|&(a, b)| a == i || b == i))
        .collect();
    (links, mirrors)
}

/// All outflow mails must sit on one account and all inflow mails on one account: one direction is a Single,
/// both on two different accounts a Transfer. Anything else is `None`: the mails disagree about the accounts.
fn resolve(pool: &[Member], cluster: &[usize]) -> Option<Movement> {
    let (mut outs, mut ins) = (Vec::new(), Vec::new());
    for &i in cluster {
        // shortcut: every non-Expense kind is inflow; no linkable Refund/InternalTransfer template exists yet, give
        // one an explicit side when it does
        let side = if pool[i].msg.txn.kind == Kind::Expense {
            &mut outs
        } else {
            &mut ins
        };
        if !side.contains(&pool[i].account) {
            side.push(pool[i].account);
        }
    }
    let msgids = cluster.iter().map(|&i| pool[i].msg.msgid).collect();
    let best = &best(pool, cluster).txn;
    match (outs.as_slice(), ins.as_slice()) {
        ([account], []) | ([], [account]) => Some(Movement::Single {
            msgids,
            account: *account,
            txn: best.clone(),
        }),
        ([from], [to]) if from != to => Some(Movement::Transfer {
            msgids,
            from: *from,
            to: *to,
            amount: best.amount,
            currency: best.currency.into(),
            occurred_at: best.occurred_at,
            merchant: best.merchant.clone(),
        }),
        _ => None,
    }
}

/// The SINPE / card-payment notice names the counterpart and reference; the alert does not.
fn best<'a>(pool: &[Member<'a>], members: &[usize]) -> &'a Msg {
    members
        .iter()
        .map(|&i| pool[i].msg)
        .min_by_key(|msg| (is_alert(msg), msg.txn.occurred_at, msg.msgid))
        .expect("clusters are never empty")
}

fn without_msgids(movement: &Movement) -> Movement {
    let mut movement = movement.clone();
    if let Movement::Single { msgids, .. } | Movement::Transfer { msgids, .. } = &mut movement {
        msgids.clear();
    }
    movement
}

fn same_money(a: &Msg, b: &Msg) -> bool {
    a.txn.amount == b.txn.amount && a.txn.currency == b.txn.currency
}

fn reference_link(a: &Msg, b: &Msg) -> bool {
    bare_reference(a).is_some()
        && bare_reference(a) == bare_reference(b)
        && same_money(a, b)
        && within_window(a, b)
}

/// `ref:`-prefixed keys are bank-internal ids, not the reference both ends of a SINPE print.
fn bare_reference(msg: &Msg) -> Option<&str> {
    msg.txn
        .txn_key
        .as_deref()
        .filter(|key| !key.starts_with("ref:") && carries_reference(msg))
}

/// Two mails that may be one movement without sharing a reference (account alert and SINPE/card payment, BAC out
/// and Promerica card payment). The caller flags a mail with several such candidates: `pair` leaves them unlinked.
pub fn may_mirror(a: &Msg, b: &Msg) -> bool {
    weak_link(a, b)
}

fn weak_link(a: &Msg, b: &Msg) -> bool {
    same_money(a, b)
        && (alert_link(a, b) || alert_link(b, a) || bac_promerica(a, b) || bac_promerica(b, a))
}

fn alert_link(alert: &Msg, other: &Msg) -> bool {
    if !is_alert(alert) || alert.txn.bank != other.txn.bank || !within_window(alert, other) {
        return false;
    }
    let debit = alert.txn.kind == Kind::Expense;
    let sinpe = if debit {
        other.txn.template.ends_with(".sinpe.out")
    } else {
        other.txn.template.ends_with(".sinpe.in")
    };
    // no digits compared: alerts print the account in another numbering than the SINPE notice, and the
    // card-payment notice names the card
    sinpe || (debit && other.txn.kind == Kind::CardPayment)
}

fn bac_promerica(out: &Msg, payment: &Msg) -> bool {
    matches!(&*out.txn.template, "bac.sinpe.out" | "bac.transfer.out")
        && payment.txn.template == "promerica.card_payment"
        && same_local_day(out, payment)
}

/// A DAVIbank card-payment mail names only the card; the out that funds it is a DAVIbank SINPE out of the same
/// amount on the same local day. A BAC out of the same amount is the leg that topped up the DAVIbank account (real
/// data: BAC out -> DAVIbank in -> DAVIbank out -> card), so it is not a candidate.
fn funds_candidate(out: &Msg, payment: &Msg) -> bool {
    payment.txn.template == "davibank.card_payment"
        && out.txn.kind == Kind::Expense
        && out.txn.template == "davibank.sinpe.out"
        && same_money(out, payment)
        && same_local_day(out, payment)
}

/// A candidate is not enough (a SINPE to a third party of the same amount would hide a real expense): the out's
/// concept must be the bank's own card-payment marker. Without it the payment waits as `ambiguous_mirror`.
fn funds_payment(out: &Msg, payment: &Msg) -> bool {
    funds_candidate(out, payment)
        && out
            .txn
            .merchant
            .to_lowercase()
            .starts_with("pago de tarjeta por dtr")
}

fn is_alert(msg: &Msg) -> bool {
    msg.txn.template.starts_with("davibank.account.")
}

fn carries_reference(msg: &Msg) -> bool {
    msg.txn.template.ends_with(".sinpe.out")
        || msg.txn.template.ends_with(".sinpe.in")
        || matches!(
            &*msg.txn.template,
            "bac.transfer.in" | "bac.transfer.out" | "promerica.card_payment"
        )
}

/// Templates whose time is the mail's Date header, not the bank's: only the local day is known.
fn dated_by_header(msg: &Msg) -> bool {
    matches!(
        &*msg.txn.template,
        "davibank.card_payment"
            | "davibank.service"
            | "promerica.apply.card"
            | "promerica.apply.service"
            | "promerica.service"
    )
}

fn within_window(a: &Msg, b: &Msg) -> bool {
    if dated_by_header(a) || dated_by_header(b) {
        return same_local_day(a, b);
    }
    let difference = a.txn.occurred_at - b.txn.occurred_at;
    difference >= -Duration::minutes(10) && difference <= Duration::minutes(10)
}

fn same_local_day(a: &Msg, b: &Msg) -> bool {
    a.txn.occurred_at.with_timezone(&Costa_Rica).date_naive()
        == b.txn.occurred_at.with_timezone(&Costa_Rica).date_naive()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[allow(clippy::too_many_arguments)]
    fn txn(
        bank: &'static str,
        template: &'static str,
        kind: Kind,
        hint: Hint,
        amount: &str,
        currency: &'static str,
        minute: i64,
        key: Option<&str>,
    ) -> ParsedTxn {
        ParsedTxn {
            template: template.into(),
            kind,
            bank: bank.into(),
            hint,
            amount: amount.parse().unwrap(),
            currency,
            occurred_at: Utc.with_ymd_and_hms(2026, 1, 2, 12, 0, 0).unwrap()
                + chrono::Duration::minutes(minute),
            merchant: "test".into(),
            txn_key: key.map(str::to_owned),
            instrument: None,
            payer: None,
        }
    }
    fn mapped(_: &str, hint: &Hint, _: &str) -> AccountRef {
        let id = match hint {
            Hint::Card(value) | Hint::Account(value) => value.parse().unwrap_or_default(),
            Hint::None => 0,
        };
        AccountRef::Mapped(Uuid::from_u128(id))
    }

    #[test]
    fn sinpe_legs_make_one_transfer() {
        let a = Msg {
            msgid: 1,
            txn: txn(
                "DAVIbank",
                "davibank.sinpe.out",
                Kind::Expense,
                Hint::Account("1111".into()),
                "1",
                "CRC",
                0,
                Some("ref"),
            ),
        };
        let b = Msg {
            msgid: 2,
            txn: txn(
                "DAVIbank",
                "davibank.sinpe.in",
                Kind::Income,
                Hint::Account("2222".into()),
                "1",
                "CRC",
                5,
                Some("ref"),
            ),
        };
        assert!(matches!(
            pair(&[a, b], &[], mapped).as_slice(),
            [Movement::Transfer { from, to, .. }]
                if *from == Uuid::from_u128(1111) && *to == Uuid::from_u128(2222)
        ));
    }

    #[test]
    fn unmapped_currency_mismatch_and_late_mirror_wait_or_merge() {
        let a = Msg {
            msgid: 1,
            txn: txn(
                "DAVIbank",
                "davibank.account.credit",
                Kind::Income,
                Hint::Account("1111".into()),
                "1",
                "CRC",
                0,
                None,
            ),
        };
        let b = Msg {
            msgid: 2,
            txn: txn(
                "DAVIbank",
                "davibank.sinpe.in",
                Kind::Income,
                Hint::Account("2222".into()),
                "1",
                "USD",
                1,
                None,
            ),
        };
        assert!(matches!(
            pair(&[a.clone(), b], &[], mapped).as_slice(),
            [Movement::Single { .. }, Movement::Single { .. }]
        ));
        assert!(matches!(
            pair(std::slice::from_ref(&a), &[], |_, _, _| {
                AccountRef::Unmapped
            })
            .as_slice(),
            [Movement::Waiting { .. }]
        ));
        assert!(matches!(
            pair(
                std::slice::from_ref(&a),
                &[Msg {
                    msgid: 9,
                    txn: a.txn.clone()
                }],
                mapped
            )
            .as_slice(),
            [Movement::Single { .. }]
        ));
    }

    #[test]
    fn window_edges_and_key_use_local_date() {
        let a = Msg {
            msgid: 1,
            txn: txn(
                "DAVIbank",
                "davibank.account.credit",
                Kind::Income,
                Hint::Account("1111".into()),
                "1",
                "CRC",
                0,
                None,
            ),
        };
        let mut b = a.clone();
        b.msgid = 2;
        b.txn.occurred_at += chrono::Duration::minutes(10);
        assert!(matches!(
            pair(&[a.clone(), b], &[], mapped).as_slice(),
            [Movement::Single { .. }, Movement::Single { .. }]
        ));
        assert!(movement_key(&a.txn, 1).contains("2026-01-02|x_gm_msgid:1"));
    }
}
