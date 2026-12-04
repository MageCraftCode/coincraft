use super::common::{MONTHS, err, ws};
use super::{Format, Hint, Kind, Mail, Outcome, ParsedTxn, Template, local_dt, parse_money};
use crate::senders::{BANCO_NACIONAL, BN_DOMAIN};
use regex::Regex;
use std::sync::LazyLock;

const PURCHASE: &str = "bncr.purchase";

pub fn template() -> Template {
    Template {
        id: PURCHASE,
        domain: BN_DOMAIN,
        subject: Regex::new(r"(?i)^Voucher Digital$").expect("static regex"),
        parse: purchase,
    }
}

fn purchase(mail: &Mail) -> Outcome {
    static RECEIPT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)comprobante de \*?compra\*? realizada en \*?(?<merchant>.+?)\*? el ",
            r"\*?(?<day>[0-9]{1,2}) de (?<month>enero|febrero|marzo|abril|mayo|junio|julio|agosto|sep?tiembre|octubre|noviembre|diciembre) de (?<year>[0-9]{4})\*? ",
            r"a las \*?(?<time>[0-9]{1,2}:[0-9]{2})\*?(?: |$)"
        ))
        .expect("static regex")
    });
    static DETAILS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)\b(?<network>[a-z]+) \*{4,}(?<digits>[0-9]{4}) NRO\. AUT: (?<auth>[0-9]+) ",
            r"REF: (?<reference>[0-9]+) TOTAL: (?<currency>CRC|USD) (?<total>[0-9][0-9,.]*)(?: |$)"
        ))
        .expect("static regex")
    });

    let text = ws(&mail.text);
    let Some(receipt) = RECEIPT.captures(&text) else {
        return super::unparsed(mail);
    };
    let Some(details) = DETAILS.captures(&text) else {
        return err(PURCHASE, "voucher details not found");
    };
    let merchant = receipt["merchant"].trim();
    let month = receipt["month"].get(..3).and_then(|prefix| {
        let prefix = if prefix.eq_ignore_ascii_case("set") {
            "sep"
        } else {
            prefix
        };
        MONTHS.iter().position(|m| m.eq_ignore_ascii_case(prefix))
    });
    let occurred_at = month.and_then(|month| {
        let date = format!("{}/{}/{}", &receipt["day"], month + 1, &receipt["year"]);
        local_dt(&date, &receipt["time"])
    });
    let Some(occurred_at) = occurred_at else {
        return err(PURCHASE, "invalid voucher date");
    };
    let Some(amount) = parse_money(&details["total"], Format::Us) else {
        return err(PURCHASE, "invalid voucher amount");
    };
    if amount.is_zero()
        || details["auth"].bytes().all(|digit| digit == b'0')
        || details["reference"].bytes().all(|digit| digit == b'0')
        || merchant.is_empty()
    {
        return err(
            PURCHASE,
            "voucher has no positive purchase, reference or merchant",
        );
    }
    Outcome::Txn(ParsedTxn {
        template: PURCHASE.into(),
        kind: Kind::Expense,
        bank: BANCO_NACIONAL.into(),
        hint: Hint::Card(details["digits"].into()),
        amount,
        currency: if details["currency"].eq_ignore_ascii_case("CRC") {
            "CRC"
        } else {
            "USD"
        },
        occurred_at,
        merchant: merchant.into(),
        payer: None,
        txn_key: Some(format!("ref:{}", &details["reference"])),
        instrument: Some(details["network"].into()),
    })
}
