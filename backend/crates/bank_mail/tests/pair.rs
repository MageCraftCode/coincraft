use bank_mail::pair::{AccountRef, Movement, Msg, pair};
use bank_mail::parse::{Hint, Kind, ParsedTxn};
use chrono::{Duration, TimeZone, Utc};
use rust_decimal::Decimal;
use uuid::Uuid;

fn msg(id: u64, kind: Kind, hint: Hint, key: Option<&str>) -> Msg {
    Msg {
        msgid: id,
        txn: ParsedTxn {
            bank: "Example".into(),
            template: "user:example.test:movement".into(),
            kind,
            hint,
            amount: "42".parse::<Decimal>().unwrap(),
            currency: "CRC",
            occurred_at: Utc.with_ymd_and_hms(2026, 1, 2, 12, 0, 0).unwrap()
                + Duration::minutes(id as i64),
            merchant: "test".into(),
            payer: None,
            txn_key: key.map(str::to_owned),
            instrument: None,
        },
    }
}

fn mapped(_: &str, hint: &Hint, _: &str) -> AccountRef {
    let id = match hint {
        Hint::Account(value) | Hint::Card(value) => value.parse().unwrap_or_default(),
        Hint::None => 0,
    };
    AccountRef::Mapped(Uuid::from_u128(id))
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
