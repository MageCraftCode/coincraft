use super::common::{err, ws};
use super::{Format, Hint, Kind, Mail, Outcome, ParsedTxn, Template, local_dt, parse_money};
use crate::senders::{DAVIVIENDA, DAVIVIENDA_DOMAIN};
use regex::Regex;
use std::sync::LazyLock;

const PURCHASE: &str = "davivienda.purchase";

pub fn template() -> Template {
    Template {
        id: PURCHASE,
        domain: DAVIVIENDA_DOMAIN,
        subject: Regex::new(r"(?i)^Davivienda Autorizaciones$").expect("static regex"),
        parse: purchase,
    }
}

fn purchase(mail: &Mail) -> Outcome {
    const INTRO: &str = "Davivienda le informa de la transacción realizada en:";
    static RECEIPT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^(?<merchant>.+?) *, el ",
            r"(?<date>[0-9]{1,2}/[0-9]{1,2}/[0-9]{4}) *, a las (?<time>[0-9]{1,2}:[0-9]{2}) *, ",
            r"con la tarjeta (?<card>.+?) terminada en \*(?<digits>[0-9]{4}) *, ",
            r"Autorización #(?<auth>[0-9]+), Ref#(?<reference>[0-9]+) *, ",
            r"en (?<currency>Colones|D[oó]lares US) por (?<amount>[0-9][0-9,]*\.[0-9]{2})$"
        ))
        .expect("static regex")
    });
    let Some((_, details)) = mail.text.split_once(INTRO) else {
        return super::unparsed(mail);
    };
    let text = ws(details.trim_start().lines().next().unwrap_or_default());
    let Some(receipt) = RECEIPT.captures(&text) else {
        return err(PURCHASE, "authorization details not found");
    };
    let merchant = receipt["merchant"].trim();
    let Some(occurred_at) = local_dt(&receipt["date"], &receipt["time"]) else {
        return err(PURCHASE, "invalid authorization date");
    };
    let Some(amount) = parse_money(&receipt["amount"], Format::Us) else {
        return err(PURCHASE, "invalid authorization amount");
    };
    if amount.is_zero()
        || receipt["auth"].bytes().all(|digit| digit == b'0')
        || receipt["reference"].bytes().all(|digit| digit == b'0')
        || merchant.is_empty()
    {
        return err(
            PURCHASE,
            "authorization has no positive purchase, reference or merchant",
        );
    }
    Outcome::Txn(ParsedTxn {
        template: PURCHASE.into(),
        kind: Kind::Expense,
        bank: DAVIVIENDA.into(),
        hint: Hint::Card(receipt["digits"].into()),
        amount,
        currency: if &receipt["currency"] == "Colones" {
            "CRC"
        } else {
            "USD"
        },
        occurred_at,
        merchant: merchant.into(),
        payer: None,
        txn_key: Some(format!("ref:{}", &receipt["reference"])),
        instrument: Some(receipt["card"].into()),
    })
}
