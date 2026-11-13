use bank_mail::pair::{AccountRef, Movement, Msg, pair};
use bank_mail::parse::{Hint, Kind, ParsedTxn};
use chrono::{Duration, TimeZone, Utc};
use rust_decimal::Decimal;
use uuid::Uuid;

fn msg(
    id: u64,
    bank: &'static str,
    template: &'static str,
    kind: Kind,
    hint: Hint,
    minute: i64,
    key: Option<&str>,
) -> Msg {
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
            merchant: "商店".into(),
            payer: None,
            txn_key: key.map(str::to_owned),
            instrument: None,
        },
    }
}

fn mapped(_: &str, hint: &Hint, _: &str) -> AccountRef {
    let id = match hint {
        Hint::Account(v) | Hint::Card(v) => v.parse::<u128>().unwrap_or(0),
        Hint::None => 0,
    };
    AccountRef::Mapped(Uuid::from_u128(id + 1))
}

fn acct(id: u128) -> Uuid {
    Uuid::from_u128(id)
}

/// Same digits at two banks are two accounts, as in the real account map.
fn by_bank(bank: &str, hint: &Hint, currency: &str) -> AccountRef {
    let offset = match bank {
        "BAC" => 1000,
        "Promerica" => 2000,
        _ => 0,
    };
    match mapped(bank, hint, currency) {
        AccountRef::Mapped(id) => AccountRef::Mapped(acct(id.as_u128() + offset)),
        unmapped => unmapped,
    }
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

fn mirror_waits(msgid: u64) -> Movement {
    Movement::Waiting {
        msgid,
        reason: "ambiguous_mirror",
        related: Vec::new(),
    }
}

fn singles(movements: &[Movement]) -> usize {
    movements
        .iter()
        .filter(|movement| matches!(movement, Movement::Single { .. }))
        .count()
}

#[test]
fn alert_and_sinpe_make_one_movement() {
    let alert = msg(
        1,
        "DAVIbank",
        "davibank.account.debit",
        Kind::Expense,
        Hint::Account("1".into()),
        0,
        None,
    );
    let sinpe = msg(
        2,
        "DAVIbank",
        "davibank.sinpe.out",
        Kind::Expense,
        Hint::Account("1".into()),
        5,
        Some("ref"),
    );
    assert_eq!(pair(&[alert, sinpe], &[], mapped).len(), 1);
}

#[test]
fn alert_and_card_payment_use_alert_account() {
    let alert = msg(
        1,
        "DAVIbank",
        "davibank.account.debit",
        Kind::Expense,
        Hint::Account("1".into()),
        0,
        None,
    );
    let payment = msg(
        2,
        "DAVIbank",
        "davibank.card_payment",
        Kind::CardPayment,
        Hint::Card("2".into()),
        5,
        None,
    );
    // the alert's account is the card payment's source
    assert!(matches!(
        pair(&[payment, alert], &[], mapped).as_slice(),
        [Movement::Transfer { from, to, .. }] if *from == acct(2) && *to == acct(3)
    ));
}

#[test]
fn bac_and_promerica_card_payment_make_one_transfer() {
    let bac = msg(
        1,
        "BAC",
        "bac.transfer.out",
        Kind::Expense,
        Hint::Account("1".into()),
        0,
        Some("ref"),
    );
    let payment = msg(
        2,
        "Promerica",
        "promerica.card_payment",
        Kind::CardPayment,
        Hint::Account("2".into()),
        600,
        Some("ref"),
    );
    assert!(matches!(
        pair(&[bac, payment], &[], mapped).as_slice(),
        [Movement::Transfer { from, to, .. }] if *from == acct(2) && *to == acct(3)
    ));
}

#[test]
fn davibank_and_bac_copies_make_one_movement() {
    let davi = msg(
        1,
        "DAVIbank",
        "davibank.sinpe.out",
        Kind::Expense,
        Hint::Account("1".into()),
        0,
        Some("ref"),
    );
    let bac = msg(
        2,
        "BAC",
        "bac.sinpe.out",
        Kind::Expense,
        Hint::Account("1".into()),
        5,
        Some("ref"),
    );
    assert_eq!(pair(&[davi, bac], &[], mapped).len(), 1);
}

#[test]
fn sinpe_legs_with_same_reference_make_one_transfer() {
    let out = msg(
        1,
        "DAVIbank",
        "davibank.sinpe.out",
        Kind::Expense,
        Hint::Account("1".into()),
        0,
        Some("ref"),
    );
    let incoming = msg(
        2,
        "DAVIbank",
        "davibank.sinpe.in",
        Kind::Income,
        Hint::Account("2".into()),
        1,
        Some("ref"),
    );
    assert!(matches!(
        pair(&[out, incoming], &[], mapped).as_slice(),
        [Movement::Transfer { from, to, .. }] if *from == acct(2) && *to == acct(3)
    ));
}

#[test]
fn ambiguity_keeps_all_movements_separate() {
    let alert = msg(
        1,
        "DAVIbank",
        "davibank.account.debit",
        Kind::Expense,
        Hint::Account("1".into()),
        0,
        None,
    );
    let first = msg(
        2,
        "DAVIbank",
        "davibank.sinpe.out",
        Kind::Expense,
        Hint::Account("1".into()),
        1,
        Some("a"),
    );
    let second = msg(
        3,
        "DAVIbank",
        "davibank.sinpe.out",
        Kind::Expense,
        Hint::Account("1".into()),
        2,
        Some("b"),
    );
    let movements = pair(&[alert, first, second], &[], mapped);
    assert_eq!(singles(&movements), 2);
    assert!(movements.contains(&mirror_waits(1)));
}

#[test]
fn negative_ten_minutes_fifty_nine_seconds_does_not_pair() {
    let a = msg(
        1,
        "DAVIbank",
        "davibank.account.debit",
        Kind::Expense,
        Hint::Account("1".into()),
        0,
        None,
    );
    let mut b = msg(
        2,
        "DAVIbank",
        "davibank.sinpe.out",
        Kind::Expense,
        Hint::Account("1".into()),
        0,
        Some("ref"),
    );
    b.txn.occurred_at -= Duration::minutes(10) + Duration::seconds(59);
    assert_eq!(singles(&pair(&[a, b], &[], mapped)), 2);
}

#[test]
fn date_header_pair_does_not_cross_local_day() {
    let alert = msg(
        1,
        "DAVIbank",
        "davibank.account.debit",
        Kind::Expense,
        Hint::Account("1".into()),
        0,
        None,
    );
    let mut payment = msg(
        2,
        "DAVIbank",
        "davibank.card_payment",
        Kind::CardPayment,
        Hint::Card("2".into()),
        0,
        None,
    );
    payment.txn.occurred_at += Duration::hours(18);
    assert_eq!(singles(&pair(&[alert, payment], &[], mapped)), 2);
}

#[test]
fn two_sinpe_outs_with_different_references_stay_separate() {
    let first = msg(
        1,
        "DAVIbank",
        "davibank.sinpe.out",
        Kind::Expense,
        Hint::Account("1".into()),
        0,
        Some("a"),
    );
    let second = msg(
        2,
        "DAVIbank",
        "davibank.sinpe.out",
        Kind::Expense,
        Hint::Account("1".into()),
        1,
        Some("b"),
    );
    assert_eq!(singles(&pair(&[first, second], &[], mapped)), 2);
}

#[test]
fn transfer_requires_distinct_mapped_accounts() {
    let out = msg(
        1,
        "DAVIbank",
        "davibank.sinpe.out",
        Kind::Expense,
        Hint::Account("1".into()),
        0,
        Some("ref"),
    );
    let incoming = msg(
        2,
        "DAVIbank",
        "davibank.sinpe.in",
        Kind::Income,
        Hint::Account("2".into()),
        1,
        Some("ref"),
    );
    let movements = pair(&[out, incoming], &[], |_, _, _| {
        AccountRef::Mapped(Uuid::nil())
    });
    assert_eq!(ambiguous(&movements), 2);
    assert_eq!(movements.len(), 2);
}

#[test]
fn same_direction_disagreement_waits_ambiguous() {
    let davi = msg(
        1,
        "DAVIbank",
        "davibank.sinpe.out",
        Kind::Expense,
        Hint::Account("1".into()),
        0,
        Some("ref"),
    );
    let bac = msg(
        2,
        "BAC",
        "bac.sinpe.out",
        Kind::Expense,
        Hint::Account("1".into()),
        5,
        Some("ref"),
    );
    let movements = pair(&[davi, bac], &[], by_bank);
    assert_eq!((movements.len(), ambiguous(&movements)), (2, 2));
}

#[test]
fn attack_ten_minutes_fifty_nine_seconds_does_not_pair() {
    let a = msg(
        1,
        "DAVIbank",
        "davibank.account.debit",
        Kind::Expense,
        Hint::Account("1".into()),
        0,
        None,
    );
    let mut b = msg(
        2,
        "DAVIbank",
        "davibank.sinpe.out",
        Kind::Expense,
        Hint::Account("1".into()),
        0,
        Some("ref"),
    );
    b.txn.occurred_at += Duration::minutes(10) + Duration::seconds(59);
    assert_eq!(singles(&pair(&[a, b], &[], mapped)), 2);
}

#[test]
fn alert_with_different_digits_and_one_candidate_links() {
    let a = msg(
        1,
        "DAVIbank",
        "davibank.account.debit",
        Kind::Expense,
        Hint::Account("1".into()),
        0,
        None,
    );
    let b = msg(
        2,
        "DAVIbank",
        "davibank.sinpe.out",
        Kind::Expense,
        Hint::Account("2".into()),
        5,
        Some("ref"),
    );
    // the user maps both numberings of the account to one account
    let movements = pair(&[a, b.clone()], &[], |_, _, _| AccountRef::Mapped(acct(7)));
    assert!(matches!(
        movements.as_slice(),
        [Movement::Single { msgids, account, txn }] if msgids.len() == 2 && *account == acct(7) && *txn == b.txn
    ));
}

#[test]
fn attack_recent_msgid_is_not_consumed_twice() {
    let recent = msg(
        9,
        "DAVIbank",
        "davibank.account.debit",
        Kind::Expense,
        Hint::Account("1".into()),
        0,
        None,
    );
    let a = msg(
        1,
        "DAVIbank",
        "davibank.sinpe.out",
        Kind::Expense,
        Hint::Account("1".into()),
        2,
        Some("a"),
    );
    let b = msg(
        2,
        "DAVIbank",
        "davibank.sinpe.out",
        Kind::Expense,
        Hint::Account("1".into()),
        3,
        Some("b"),
    );
    assert_eq!(singles(&pair(&[a, b], &[recent], mapped)), 2);
}

#[test]
fn attack_duplicate_msgid_does_not_duplicate_consumption() {
    let a = msg(
        1,
        "DAVIbank",
        "davibank.sinpe.out",
        Kind::Expense,
        Hint::Account("1".into()),
        0,
        Some("ref"),
    );
    assert_eq!(pair(&[a.clone(), a], &[], mapped).len(), 1);
}

#[test]
fn attack_exactly_ten_minutes_pairs() {
    let a = msg(
        1,
        "DAVIbank",
        "davibank.account.debit",
        Kind::Expense,
        Hint::Account("1".into()),
        0,
        None,
    );
    let b = msg(
        2,
        "DAVIbank",
        "davibank.sinpe.out",
        Kind::Expense,
        Hint::Account("1".into()),
        10,
        Some("ref"),
    );
    assert_eq!(pair(&[a, b], &[], mapped).len(), 1);
}

#[test]
fn attack_local_midnight_blocks_cross_bank_pair() {
    let a = msg(
        1,
        "BAC",
        "bac.transfer.out",
        Kind::Expense,
        Hint::Account("1".into()),
        0,
        Some("ref"),
    );
    let mut b = msg(
        2,
        "Promerica",
        "promerica.card_payment",
        Kind::CardPayment,
        Hint::Account("2".into()),
        0,
        Some("ref"),
    );
    b.txn.occurred_at += Duration::hours(18);
    assert_eq!(singles(&pair(&[a, b], &[], mapped)), 2);
}

#[test]
fn attack_empty_strings_do_not_panic() {
    let a = msg(1, "", "", Kind::Expense, Hint::Account("".into()), 0, None);
    assert_eq!(pair(&[a], &[], mapped).len(), 1);
}

#[test]
fn attack_huge_amount_and_unicode_merchant_do_not_panic() {
    let mut a = msg(
        1,
        "DAVIbank",
        "davibank.account.debit",
        Kind::Expense,
        Hint::Account("1".into()),
        0,
        None,
    );
    a.txn.amount = Decimal::MAX;
    a.txn.merchant = "商店 🦀".into();
    assert_eq!(pair(&[a], &[], mapped).len(), 1);
}

#[test]
fn q2_two_purchases_are_two_singles() {
    let a = msg(
        1,
        "DAVIbank",
        "davibank.purchase",
        Kind::Expense,
        Hint::Card("1".into()),
        0,
        Some("a"),
    );
    let b = msg(
        2,
        "DAVIbank",
        "davibank.purchase",
        Kind::Expense,
        Hint::Card("1".into()),
        1,
        Some("b"),
    );
    assert_eq!(singles(&pair(&[a, b], &[], mapped)), 2);
}

#[test]
fn q4_eleven_minutes_is_not_paired() {
    let a = msg(
        1,
        "DAVIbank",
        "davibank.account.debit",
        Kind::Expense,
        Hint::Account("1".into()),
        0,
        None,
    );
    let b = msg(
        2,
        "DAVIbank",
        "davibank.sinpe.out",
        Kind::Expense,
        Hint::Account("1".into()),
        11,
        Some("ref"),
    );
    assert_eq!(singles(&pair(&[a, b], &[], mapped)), 2);
}

#[test]
fn q7_different_references_stay_separate() {
    let a = msg(
        1,
        "DAVIbank",
        "davibank.sinpe.out",
        Kind::Expense,
        Hint::Account("1".into()),
        0,
        Some("a"),
    );
    let b = msg(
        2,
        "DAVIbank",
        "davibank.sinpe.in",
        Kind::Income,
        Hint::Account("2".into()),
        1,
        Some("b"),
    );
    assert_eq!(singles(&pair(&[a, b], &[], mapped)), 2);
}

#[test]
fn q9_recent_pair_merges() {
    let a = msg(
        1,
        "DAVIbank",
        "davibank.account.debit",
        Kind::Expense,
        Hint::Account("1".into()),
        0,
        None,
    );
    let b = msg(
        9,
        "DAVIbank",
        "davibank.sinpe.out",
        Kind::Expense,
        Hint::Account("1".into()),
        1,
        Some("ref"),
    );
    assert!(matches!(
        pair(&[a], &[b], mapped).as_slice(),
        [Movement::Merge { into_msgid: 9, .. }]
    ));
}

#[test]
fn q11a_uppercase_bac() {
    let a = msg(
        1,
        "BAC",
        "bac.transfer.out",
        Kind::Expense,
        Hint::Account("1".into()),
        0,
        Some("ref"),
    );
    let b = msg(
        2,
        "Promerica",
        "promerica.card_payment",
        Kind::CardPayment,
        Hint::Account("2".into()),
        1,
        Some("ref"),
    );
    assert_eq!(pair(&[a, b], &[], mapped).len(), 1);
}

#[test]
fn q11b_davibank_subdomain() {
    assert_eq!(
        bank_mail::senders::bank_of("mail.davibank.cr"),
        Some("DAVIbank")
    );
}
#[test]
fn q11c_scotiabank() {
    assert_eq!(
        bank_mail::senders::bank_of("alerts.scotiabank.com"),
        Some("DAVIbank")
    );
}
#[test]
fn q11d_unknown_bank() {
    assert_eq!(bank_mail::senders::bank_of("example.invalid"), None);
}

#[test]
fn credit_alert_does_not_link_to_sinpe_out() {
    let alert = msg(
        1,
        "DAVIbank",
        "davibank.account.credit",
        Kind::Income,
        Hint::Account("1".into()),
        0,
        None,
    );
    let out = msg(
        2,
        "DAVIbank",
        "davibank.sinpe.out",
        Kind::Expense,
        Hint::Account("1".into()),
        1,
        Some("ref"),
    );
    assert_eq!(singles(&pair(&[alert, out], &[], mapped)), 2);
}

#[test]
fn davibank_alert_does_not_link_to_bac_sinpe_with_same_tail() {
    let alert = msg(
        1,
        "DAVIbank",
        "davibank.account.debit",
        Kind::Expense,
        Hint::Account("1".into()),
        0,
        None,
    );
    let bac = msg(
        2,
        "BAC",
        "bac.sinpe.out",
        Kind::Expense,
        Hint::Account("1".into()),
        1,
        Some("ref"),
    );
    // bank-blind map: linking them would leave one Single
    assert_eq!(singles(&pair(&[alert, bac], &[], mapped)), 2);
}

#[test]
fn own_account_davibank_sinpe_four_mails_make_one_transfer() {
    let out = msg(
        1,
        "DAVIbank",
        "davibank.sinpe.out",
        Kind::Expense,
        Hint::Account("1".into()),
        0,
        Some("123"),
    );
    let incoming = msg(
        2,
        "DAVIbank",
        "davibank.sinpe.in",
        Kind::Income,
        Hint::Account("2".into()),
        0,
        Some("123"),
    );
    let debit = msg(
        3,
        "DAVIbank",
        "davibank.account.debit",
        Kind::Expense,
        Hint::Account("1".into()),
        1,
        None,
    );
    let credit = msg(
        4,
        "DAVIbank",
        "davibank.account.credit",
        Kind::Income,
        Hint::Account("2".into()),
        1,
        None,
    );
    let movements = pair(&[debit, credit, incoming, out], &[], by_bank);
    let [
        Movement::Transfer {
            msgids, from, to, ..
        },
    ] = movements.as_slice()
    else {
        panic!("{movements:?}");
    };
    let mut msgids = msgids.clone();
    msgids.sort_unstable();
    assert_eq!((msgids, *from, *to), (vec![1, 2, 3, 4], acct(2), acct(3)));
}

#[test]
fn davibank_to_bac_sinpe_with_shared_reference_is_one_transfer() {
    let out = msg(
        1,
        "DAVIbank",
        "davibank.sinpe.out",
        Kind::Expense,
        Hint::Account("1".into()),
        0,
        Some("123"),
    );
    let alert = msg(
        2,
        "DAVIbank",
        "davibank.account.debit",
        Kind::Expense,
        Hint::Account("1".into()),
        0,
        None,
    );
    let bac = msg(
        3,
        "BAC",
        "bac.sinpe.in",
        Kind::Income,
        Hint::Account("1".into()),
        1,
        Some("123"),
    );
    let mails = [out, alert, bac];
    assert!(matches!(
        pair(&mails, &[], by_bank).as_slice(),
        [Movement::Transfer { msgids, from, to, .. }]
            if msgids.len() == 3 && *from == acct(2) && *to == acct(1002)
    ));
    let bac_unmapped = |bank: &str, hint: &Hint, currency: &str| {
        if bank == "BAC" {
            AccountRef::Unmapped
        } else {
            by_bank(bank, hint, currency)
        }
    };
    let movements = pair(&mails, &[], bac_unmapped);
    assert_eq!(movements.len(), 2);
    assert!(movements.contains(&Movement::Waiting {
        msgid: 3,
        reason: "Cuenta sin asignar",
        related: Vec::new()
    }));
    assert!(movements.iter().any(|movement| matches!(
        movement,
        Movement::Single { msgids, account, txn } if msgids.len() == 2 && *account == acct(2) && txn.template == "davibank.sinpe.out"
    )));
}

#[test]
fn late_in_leg_upgrades_recent_expense_to_transfer() {
    let out = msg(
        9,
        "DAVIbank",
        "davibank.sinpe.out",
        Kind::Expense,
        Hint::Account("1".into()),
        0,
        Some("123"),
    );
    let alert = msg(
        8,
        "DAVIbank",
        "davibank.account.debit",
        Kind::Expense,
        Hint::Account("1".into()),
        0,
        None,
    );
    let incoming = msg(
        1,
        "DAVIbank",
        "davibank.sinpe.in",
        Kind::Income,
        Hint::Account("2".into()),
        1,
        Some("123"),
    );
    let movements = pair(&[incoming], &[out, alert], by_bank);
    let [Movement::Upgrade { entry_msgids, into }] = movements.as_slice() else {
        panic!("{movements:?}");
    };
    assert_eq!(entry_msgids, &[9, 8]);
    assert!(matches!(
        into.as_ref(),
        Movement::Transfer { msgids, from, to, .. }
            if msgids.len() == 3 && *from == acct(2) && *to == acct(3)
    ));
}

#[test]
fn card_pairs_across_runs_upgrade() {
    let bac = msg(
        9,
        "BAC",
        "bac.transfer.out",
        Kind::Expense,
        Hint::Account("1".into()),
        0,
        Some("77"),
    );
    let promerica = msg(
        1,
        "Promerica",
        "promerica.card_payment",
        Kind::CardPayment,
        Hint::Account("2".into()),
        60,
        Some("88"),
    );
    assert!(matches!(
        pair(&[promerica], &[bac], by_bank).as_slice(),
        [Movement::Upgrade { entry_msgids, into }]
            if entry_msgids == &[9] && matches!(into.as_ref(), Movement::Transfer { from, to, .. } if *from == acct(1002) && *to == acct(2003))
    ));
    let alert = msg(
        8,
        "DAVIbank",
        "davibank.account.debit",
        Kind::Expense,
        Hint::Account("1".into()),
        0,
        None,
    );
    let payment = msg(
        2,
        "DAVIbank",
        "davibank.card_payment",
        Kind::CardPayment,
        Hint::Card("5".into()),
        30,
        None,
    );
    assert!(matches!(
        pair(&[payment], &[alert], by_bank).as_slice(),
        [Movement::Upgrade { entry_msgids, into }]
            if entry_msgids == &[8] && matches!(into.as_ref(), Movement::Transfer { from, to, .. } if *from == acct(2) && *to == acct(6))
    ));
}

#[test]
fn rerun_overlap_message_is_the_recent_copy() {
    let out = msg(
        1,
        "DAVIbank",
        "davibank.sinpe.out",
        Kind::Expense,
        Hint::Account("1".into()),
        0,
        Some("123"),
    );
    let same = std::slice::from_ref(&out);
    assert!(pair(same, same, mapped).is_empty());
}

#[test]
fn alert_with_two_candidates_and_different_digits_does_not_link() {
    let alert = msg(
        1,
        "DAVIbank",
        "davibank.account.debit",
        Kind::Expense,
        Hint::Account("1".into()),
        0,
        None,
    );
    let first = msg(
        2,
        "DAVIbank",
        "davibank.sinpe.out",
        Kind::Expense,
        Hint::Account("2".into()),
        1,
        Some("a"),
    );
    let second = msg(
        3,
        "DAVIbank",
        "davibank.sinpe.out",
        Kind::Expense,
        Hint::Account("3".into()),
        2,
        Some("b"),
    );
    let same = |_: &str, _: &Hint, _: &str| AccountRef::Mapped(acct(7));
    let movements = pair(&[alert, first, second], &[], same);
    assert_eq!(singles(&movements), 2);
    assert!(movements.contains(&mirror_waits(1)));
}

#[test]
fn dtr_three_mail_cluster_is_one_transfer() {
    let bac = msg(
        1,
        "BAC",
        "bac.sinpe.out",
        Kind::Expense,
        Hint::Account("10".into()),
        0,
        Some("123"),
    );
    let dtr_out = msg(
        2,
        "DAVIbank",
        "davibank.sinpe.out",
        Kind::Expense,
        Hint::Account("20".into()),
        0,
        Some("123"),
    );
    let dtr_in = msg(
        3,
        "DAVIbank",
        "davibank.sinpe.in",
        Kind::Income,
        Hint::Account("30".into()),
        1,
        Some("123"),
    );
    // onboarding maps the DAVIbank DTR hint of the BAC account to that BAC account
    let map = |_: &str, hint: &Hint, _: &str| {
        AccountRef::Mapped(if *hint == Hint::Account("30".into()) {
            acct(2)
        } else {
            acct(1)
        })
    };
    let movements = pair(&[dtr_in, bac, dtr_out], &[], map);
    assert!(matches!(
        movements.as_slice(),
        [Movement::Transfer { msgids, from, to, .. }]
            if msgids.len() == 3 && *from == acct(1) && *to == acct(2)
    ));
}

#[test]
fn late_disagreeing_mail_waits_without_touching_the_entry() {
    let out = msg(
        9,
        "DAVIbank",
        "davibank.sinpe.out",
        Kind::Expense,
        Hint::Account("1".into()),
        0,
        Some("123"),
    );
    let bac = msg(
        1,
        "BAC",
        "bac.sinpe.out",
        Kind::Expense,
        Hint::Account("1".into()),
        1,
        Some("123"),
    );
    assert_eq!(
        pair(&[bac], &[out], by_bank),
        [Movement::Waiting {
            msgid: 1,
            reason: "ambiguous_accounts",
            related: vec![1, 9]
        }]
    );
}

#[test]
fn new_mail_joining_two_recent_entries_upgrades_both() {
    let alert = msg(
        1,
        "DAVIbank",
        "davibank.account.debit",
        Kind::Expense,
        Hint::Account("1".into()),
        0,
        None,
    );
    let bac = msg(
        2,
        "BAC",
        "bac.sinpe.in",
        Kind::Income,
        Hint::Account("2".into()),
        0,
        Some("123"),
    );
    let out = msg(
        3,
        "DAVIbank",
        "davibank.sinpe.out",
        Kind::Expense,
        Hint::Account("9".into()),
        1,
        Some("123"),
    );
    let map =
        |bank: &str, _: &Hint, _: &str| AccountRef::Mapped(acct(if bank == "BAC" { 2 } else { 1 }));
    let movements = pair(&[out], &[alert, bac], map);
    assert!(
        matches!(
            movements.as_slice(),
            [Movement::Upgrade { entry_msgids, into }]
                if entry_msgids == &[1, 2]
                    && matches!(into.as_ref(), Movement::Transfer { from, to, .. } if *from == acct(1) && *to == acct(2))
        ),
        "{movements:?}"
    );
}

fn funding_out(id: u64, template: &'static str, minute: i64, key: &str) -> Msg {
    let mut out = msg(
        id,
        "DAVIbank",
        template,
        Kind::Expense,
        Hint::Account("1".into()),
        minute,
        Some(key),
    );
    out.txn.merchant = "Pago de tarjeta por DTR".into();
    out
}

fn davi_card_payment(id: u64, minute: i64) -> Msg {
    msg(
        id,
        "DAVIbank",
        "davibank.card_payment",
        Kind::CardPayment,
        Hint::Card("2".into()),
        minute,
        None,
    )
}

#[test]
fn card_payment_and_its_funding_sinpe_make_one_transfer() {
    let movements = pair(
        &[
            funding_out(1, "davibank.sinpe.out", 0, "r1"),
            davi_card_payment(2, 5),
        ],
        &[],
        mapped,
    );
    assert!(matches!(
        movements.as_slice(),
        [Movement::Transfer { from, to, msgids, .. }] if *from == acct(2) && *to == acct(3) && msgids.len() == 2
    ));
}

#[test]
fn real_trio_sinpe_alert_and_card_payment_make_one_transfer() {
    let alert = msg(
        3,
        "DAVIbank",
        "davibank.account.debit",
        Kind::Expense,
        Hint::Account("1".into()),
        1,
        None,
    );
    let movements = pair(
        &[
            funding_out(1, "davibank.sinpe.out", 0, "r1"),
            davi_card_payment(2, 5),
            alert,
        ],
        &[],
        mapped,
    );
    assert!(matches!(
        movements.as_slice(),
        [Movement::Transfer { from, to, msgids, .. }] if *from == acct(2) && *to == acct(3) && msgids.len() == 3
    ));
}

#[test]
fn card_payment_without_own_card_evidence_waits_and_the_sinpe_stays_an_expense() {
    let mut third_party = funding_out(1, "davibank.sinpe.out", 0, "r1");
    third_party.txn.merchant = "Mitad mensualidad".into();
    let movements = pair(&[third_party, davi_card_payment(2, 5)], &[], mapped);
    assert!(movements.contains(&mirror_waits(2)));
    assert_eq!(singles(&movements), 1);
}

#[test]
fn card_payment_with_two_funding_candidates_waits() {
    let movements = pair(
        &[
            funding_out(1, "davibank.sinpe.out", 0, "r1"),
            funding_out(2, "davibank.sinpe.out", 3, "r2"),
            davi_card_payment(3, 5),
        ],
        &[],
        mapped,
    );
    assert!(movements.contains(&mirror_waits(3)));
    assert_eq!(singles(&movements), 2);
}

#[test]
fn card_payment_on_another_local_day_stays_separate() {
    let movements = pair(
        &[
            funding_out(1, "davibank.sinpe.out", 0, "r1"),
            davi_card_payment(2, 1440),
        ],
        &[],
        mapped,
    );
    assert_eq!(singles(&movements), 2);
}
