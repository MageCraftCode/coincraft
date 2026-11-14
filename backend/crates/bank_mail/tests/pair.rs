use bank_mail::pair::{AccountRef, Movement, Msg, pair};
use bank_mail::parse::{Hint, Kind, ParsedTxn};
use chrono::{Duration, TimeZone, Utc};
use rust_decimal::Decimal;
use uuid::Uuid;

// Same shape as `bank_mail::pattern::template_id`: user:<domain>:<8 hex>.
const TRANSFER: &str = "user:example.test:0a1b2c3d";
const CARD: &str = "user:example.test:4e5f6a7b";
const EXPENSE: &str = "user:example.test:89abcdef";

fn msg_at(
    id: u64,
    bank: &'static str,
    kind: Kind,
    hint: Hint,
    minute: i64,
    key: Option<&str>,
) -> Msg {
    let template = match kind {
        Kind::InternalTransfer => TRANSFER,
        Kind::CardPayment => CARD,
        _ => EXPENSE,
    };
    Msg {
        msgid: id,
        txn: ParsedTxn {
            bank: bank.into(),
            template: template.into(),
            kind,
            hint,
            amount: "42".parse::<Decimal>().unwrap(),
            currency: "CRC",
            occurred_at: Utc.with_ymd_and_hms(2026, 1, 2, 12, 0, 0).unwrap()
                + Duration::minutes(minute),
            merchant: "test".into(),
            payer: None,
            txn_key: key.map(str::to_owned),
            instrument: None,
        },
    }
}

fn msg(id: u64, kind: Kind, hint: Hint, key: Option<&str>) -> Msg {
    msg_at(id, "Example", kind, hint, id as i64, key)
}

fn acct(id: u128) -> Uuid {
    Uuid::from_u128(id)
}

fn mapped(_: &str, hint: &Hint, _: &str) -> AccountRef {
    let id = match hint {
        Hint::Account(value) | Hint::Card(value) => value.parse().unwrap_or_default(),
        Hint::None => 0,
    };
    AccountRef::Mapped(acct(id))
}

/// Same digits at two banks are two accounts, as in the real account map.
fn by_bank(bank: &str, hint: &Hint, currency: &str) -> AccountRef {
    let offset = if bank == "BAC" { 1000 } else { 0 };
    match mapped(bank, hint, currency) {
        AccountRef::Mapped(id) => AccountRef::Mapped(acct(id.as_u128() + offset)),
        unmapped => unmapped,
    }
}

fn singles(movements: &[Movement]) -> usize {
    movements
        .iter()
        .filter(|movement| matches!(movement, Movement::Single { .. }))
        .count()
}

fn ambiguous(movements: &[Movement]) -> usize {
    movements
        .iter()
        .filter(|movement| {
            matches!(
                movement,
                Movement::Waiting {
                    reason: "ambiguous_accounts",
                    ..
                }
            )
        })
        .count()
}

fn expense(id: u64, hint: &str, minute: i64, key: &str) -> Msg {
    msg_at(
        id,
        "Example",
        Kind::Expense,
        Hint::Account(hint.into()),
        minute,
        Some(key),
    )
}

fn transfer_leg(id: u64, hint: &str, minute: i64, key: &str) -> Msg {
    msg_at(
        id,
        "Example",
        Kind::InternalTransfer,
        Hint::Account(hint.into()),
        minute,
        Some(key),
    )
}

#[test]
fn unmapped_mail_waits() {
    let mail = msg(1, Kind::Expense, Hint::Account("1".into()), None);
    assert!(matches!(
        pair(&[mail], &[], |_, _, _| AccountRef::Unmapped).as_slice(),
        [Movement::Waiting {
            reason: "Cuenta sin asignar",
            ..
        }]
    ));
}

#[test]
fn user_internal_transfer_upgrades_recent_expense() {
    let old = msg(
        1,
        Kind::Expense,
        Hint::Account("1".into()),
        Some("transfer-1"),
    );
    let new = msg(
        2,
        Kind::InternalTransfer,
        Hint::Account("2".into()),
        Some("transfer-1"),
    );
    assert!(matches!(
        pair(&[new], &[old], mapped).as_slice(),
        [Movement::Upgrade { into, .. }] if matches!(into.as_ref(), Movement::Transfer { from, to, .. } if *from == Uuid::from_u128(1) && *to == Uuid::from_u128(2))
    ));
}

#[test]
fn duplicate_msgid_is_one_movement() {
    let mail = msg(1, Kind::Expense, Hint::Account("1".into()), None);
    assert_eq!(pair(&[mail.clone(), mail], &[], mapped).len(), 1);
}

#[test]
fn same_reference_out_and_transfer_leg_make_one_transfer() {
    let movements = pair(
        &[expense(1, "1", 0, "ref"), transfer_leg(2, "2", 1, "ref")],
        &[],
        mapped,
    );
    assert!(matches!(
        movements.as_slice(),
        [Movement::Transfer { from, to, msgids, .. }] if *from == acct(1) && *to == acct(2) && msgids.len() == 2
    ));
}

#[test]
fn card_payment_pairs_across_banks_with_its_funding_expense() {
    let bac = msg_at(
        1,
        "BAC",
        Kind::Expense,
        Hint::Account("1".into()),
        0,
        Some("ref"),
    );
    let payment = msg_at(
        2,
        "Promerica",
        Kind::CardPayment,
        Hint::Card("2".into()),
        6,
        Some("ref"),
    );
    assert!(matches!(
        pair(&[bac, payment], &[], by_bank).as_slice(),
        [Movement::Transfer { from, to, .. }] if *from == acct(1001) && *to == acct(2)
    ));
}

#[test]
fn three_mail_cluster_with_one_unmapped_leg_waits_and_keeps_the_rest() {
    let movements = pair(
        &[expense(1, "1", 0, "123"), transfer_leg(2, "9", 1, "123")],
        &[],
        |_, hint, _| {
            if *hint == Hint::Account("9".into()) {
                AccountRef::Unmapped
            } else {
                AccountRef::Mapped(acct(1))
            }
        },
    );
    assert_eq!(movements.len(), 2);
    assert!(movements.contains(&Movement::Waiting {
        msgid: 2,
        reason: "Cuenta sin asignar",
        related: Vec::new()
    }));
    assert_eq!(singles(&movements), 1);
}

#[test]
fn two_outs_and_one_transfer_leg_make_one_transfer() {
    // an out mail from two banks for the same movement: both sit on the source account
    let bac = msg_at(
        1,
        "BAC",
        Kind::Expense,
        Hint::Account("10".into()),
        0,
        Some("123"),
    );
    let davi = msg_at(
        2,
        "DAVIbank",
        Kind::Expense,
        Hint::Account("20".into()),
        0,
        Some("123"),
    );
    let leg = msg_at(
        3,
        "DAVIbank",
        Kind::InternalTransfer,
        Hint::Account("30".into()),
        1,
        Some("123"),
    );
    let map = |_: &str, hint: &Hint, _: &str| {
        AccountRef::Mapped(if *hint == Hint::Account("30".into()) {
            acct(2)
        } else {
            acct(1)
        })
    };
    assert!(matches!(
        pair(&[leg, bac, davi], &[], map).as_slice(),
        [Movement::Transfer { msgids, from, to, .. }]
            if msgids.len() == 3 && *from == acct(1) && *to == acct(2)
    ));
}

#[test]
fn transfer_requires_distinct_mapped_accounts() {
    let movements = pair(
        &[expense(1, "1", 0, "ref"), transfer_leg(2, "2", 1, "ref")],
        &[],
        |_, _, _| AccountRef::Mapped(Uuid::nil()),
    );
    assert_eq!((movements.len(), ambiguous(&movements)), (2, 2));
}

#[test]
fn same_direction_disagreement_waits_ambiguous() {
    let davi = msg_at(
        1,
        "DAVIbank",
        Kind::InternalTransfer,
        Hint::Account("1".into()),
        0,
        Some("ref"),
    );
    let bac = msg_at(
        2,
        "BAC",
        Kind::InternalTransfer,
        Hint::Account("1".into()),
        5,
        Some("ref"),
    );
    let movements = pair(&[davi, bac], &[], by_bank);
    assert_eq!((movements.len(), ambiguous(&movements)), (2, 2));
}

#[test]
fn mails_without_a_transfer_kind_never_link() {
    let income = msg_at(
        2,
        "Example",
        Kind::Income,
        Hint::Account("2".into()),
        1,
        Some("ref"),
    );
    assert_eq!(
        singles(&pair(&[expense(1, "1", 0, "ref"), income], &[], mapped)),
        2
    );
    assert_eq!(
        singles(&pair(
            &[expense(1, "1", 0, "ref"), expense(2, "1", 1, "ref")],
            &[],
            mapped
        )),
        2
    );
}

#[test]
fn mails_without_a_reference_never_link() {
    let a = msg(1, Kind::Expense, Hint::Account("1".into()), None);
    let b = msg(2, Kind::InternalTransfer, Hint::Account("2".into()), None);
    assert_eq!(singles(&pair(&[a, b], &[], mapped)), 2);
}

#[test]
fn bank_internal_ref_keys_are_not_transfer_references() {
    let movements = pair(
        &[
            expense(1, "1", 0, "ref:9"),
            transfer_leg(2, "2", 1, "ref:9"),
        ],
        &[],
        mapped,
    );
    assert_eq!(singles(&movements), 2);
}

#[test]
fn different_references_stay_separate() {
    let movements = pair(
        &[expense(1, "1", 0, "a"), transfer_leg(2, "2", 1, "b")],
        &[],
        mapped,
    );
    assert_eq!(singles(&movements), 2);
}

#[test]
fn different_amount_or_currency_does_not_link() {
    let mut amount = transfer_leg(2, "2", 1, "ref");
    amount.txn.amount = "43".parse().unwrap();
    assert_eq!(
        singles(&pair(&[expense(1, "1", 0, "ref"), amount], &[], mapped)),
        2
    );
    let mut currency = transfer_leg(2, "2", 1, "ref");
    currency.txn.currency = "USD";
    assert_eq!(
        singles(&pair(&[expense(1, "1", 0, "ref"), currency], &[], mapped)),
        2
    );
}

#[test]
fn window_is_ten_minutes_either_way_inclusive() {
    let at = |minute: i64, seconds: i64| {
        let mut leg = transfer_leg(2, "2", minute, "ref");
        leg.txn.occurred_at += Duration::seconds(seconds);
        pair(&[expense(1, "1", 0, "ref"), leg], &[], mapped)
    };
    assert_eq!(at(10, 0).len(), 1);
    assert_eq!(at(-10, 0).len(), 1);
    assert_eq!(singles(&at(10, 59)), 2);
    assert_eq!(singles(&at(-10, -59)), 2);
    assert_eq!(singles(&at(11, 0)), 2);
}

#[test]
fn header_dated_template_pairs_within_the_local_day_only() {
    let hours = |h: i64| {
        let mut leg = msg_at(
            2,
            "Example",
            Kind::CardPayment,
            Hint::Card("2".into()),
            0,
            Some("ref"),
        );
        leg.txn.template = "davibank.service".into();
        leg.txn.occurred_at += Duration::hours(h);
        pair(&[expense(1, "1", 0, "ref"), leg], &[], mapped)
    };
    // 12:00 UTC is 06:00 in Costa Rica: +5 h is the same local day, +18 h the next one
    assert_eq!(hours(5).len(), 1);
    assert_eq!(singles(&hours(18)), 2);
}

#[test]
fn two_purchases_are_two_singles() {
    let a = msg(1, Kind::Expense, Hint::Card("1".into()), Some("a"));
    let b = msg(2, Kind::Expense, Hint::Card("1".into()), Some("b"));
    assert_eq!(singles(&pair(&[a, b], &[], mapped)), 2);
}

#[test]
fn recent_transfer_absorbs_a_duplicate_leg_as_merge() {
    let out = expense(8, "1", 0, "ref");
    let leg = transfer_leg(9, "2", 1, "ref");
    let copy = transfer_leg(1, "2", 2, "ref");
    assert!(matches!(
        pair(&[copy], &[out, leg], mapped).as_slice(),
        [Movement::Merge { into_msgid: 8, msgids }] if msgids == &[1]
    ));
}

#[test]
fn rerun_overlap_message_is_the_recent_copy() {
    let leg = transfer_leg(1, "2", 0, "123");
    let same = std::slice::from_ref(&leg);
    assert!(pair(same, same, mapped).is_empty());
}

#[test]
fn card_payment_upgrades_recent_expense_across_runs() {
    let bac = msg_at(
        9,
        "BAC",
        Kind::Expense,
        Hint::Account("1".into()),
        0,
        Some("77"),
    );
    let payment = msg_at(
        1,
        "Promerica",
        Kind::CardPayment,
        Hint::Account("2".into()),
        5,
        Some("77"),
    );
    assert!(matches!(
        pair(&[payment], &[bac], by_bank).as_slice(),
        [Movement::Upgrade { entry_msgids, into }]
            if entry_msgids == &[9] && matches!(into.as_ref(), Movement::Transfer { from, to, .. } if *from == acct(1001) && *to == acct(2))
    ));
}

#[test]
fn late_disagreeing_mail_waits_without_touching_the_entry() {
    let recent = msg_at(
        9,
        "DAVIbank",
        Kind::InternalTransfer,
        Hint::Account("1".into()),
        0,
        Some("123"),
    );
    let late = msg_at(
        1,
        "BAC",
        Kind::InternalTransfer,
        Hint::Account("1".into()),
        1,
        Some("123"),
    );
    assert_eq!(
        pair(&[late], &[recent], by_bank),
        [Movement::Waiting {
            msgid: 1,
            reason: "ambiguous_accounts",
            related: vec![1, 9]
        }]
    );
}

#[test]
fn new_mail_joining_two_recent_entries_upgrades_both() {
    // two same-reference expenses were separate entries: only the new transfer leg links them
    let first = expense(1, "1", 0, "123");
    let second = expense(2, "1", 0, "123");
    let leg = transfer_leg(3, "2", 1, "123");
    let movements = pair(&[leg], &[first, second], mapped);
    assert!(
        matches!(
            movements.as_slice(),
            [Movement::Upgrade { entry_msgids, into }]
                if entry_msgids == &[1, 2]
                    && matches!(into.as_ref(), Movement::Transfer { from, to, msgids, .. } if *from == acct(1) && *to == acct(2) && msgids.len() == 3)
        ),
        "{movements:?}"
    );
}

#[test]
fn recent_mail_outside_the_window_does_not_join() {
    let recent = expense(9, "1", 0, "ref");
    let leg = transfer_leg(1, "2", 11, "ref");
    assert_eq!(singles(&pair(&[leg], &[recent], mapped)), 1);
}

#[test]
fn empty_strings_and_extremes_do_not_panic() {
    let a = msg_at(1, "", Kind::Expense, Hint::Account("".into()), 0, None);
    assert_eq!(pair(&[a], &[], mapped).len(), 1);
    let mut b = msg(2, Kind::Expense, Hint::Account("1".into()), None);
    b.txn.amount = Decimal::MAX;
    b.txn.merchant = "商店 🦀".into();
    assert_eq!(pair(&[b], &[], mapped).len(), 1);
}
