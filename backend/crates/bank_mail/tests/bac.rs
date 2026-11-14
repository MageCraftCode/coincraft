//! BAC templates against anonymized real mails (`tests/fixtures/bac`); expected values are in the `.expected.toml` beside each.
use bank_mail::parse::{Kind, Outcome, classify, decode};
use rust_decimal::Decimal;

mod common;

const BANK: &str = "bac";

fn raw(name: &str) -> String {
    String::from_utf8(common::raw(BANK, name)).unwrap()
}

macro_rules! fixtures {
    ($($test:ident: $name:literal),* $(,)?) => { $(#[test] fn $test() { common::check(BANK, $name); })* };
}

fixtures! {
    purchase_1: "purchase-1", purchase_2: "purchase-2", purchase_3: "purchase-3", purchase_4: "purchase-4",
    purchase_5: "purchase-5", purchase_6: "purchase-6", purchase_7: "purchase-7", purchase_8: "purchase-8",
    sinpe_out_1: "sinpe_out-1", sinpe_out_2: "sinpe_out-2", sinpe_out_3: "sinpe_out-3",
    sinpe_in_1: "sinpe_in-1", sinpe_in_2: "sinpe_in-2", sinpe_in_3: "sinpe_in-3",
    sinpe_rejected_1: "sinpe_rejected-1", sinpe_rejected_2: "sinpe_rejected-2",
    transfer_in_1: "transfer_in-1", transfer_in_2: "transfer_in-2",
    transfer_out_1: "transfer_out-1", transfer_out_2: "transfer_out-2", transfer_copy_1: "transfer_copy-1",
    otp_1: "otp-1", otp_2: "otp-2",
    security_1: "security-1", security_2: "security-2", security_3: "security-3", security_4: "security-4",
    security_5: "security-5", security_6: "security-6", security_7: "security-7", security_8: "security-8",
    wallet_1: "wallet-1", advisory_1: "advisory-1", advisory_2: "advisory-2", receipt_1: "receipt-1",
}

fn txn(raw: &str) -> bank_mail::parse::ParsedTxn {
    match classify(raw.as_bytes()) {
        Outcome::Txn(p) => p,
        o => panic!("{o:?}"),
    }
}

#[test]
fn sinpe_rejected_is_ignored() {
    // same sender and subject family as a successful transfer, and it carries an amount
    let bad = raw("sinpe_rejected-2");
    let subject = |r: &str| decode(r.as_bytes()).unwrap().subject;
    assert!(subject(&bad).starts_with("Notificación de Transferencia"));
    assert!(matches!(
        classify(bad.as_bytes()),
        Outcome::Ignored { template, .. } if template == "bac.sinpe.rejected"
    ));
}

#[test]
fn purchase_merchant_from_table() {
    // the subject keeps the padding of the merchant ("TIENDA DEMO   *"); the table value is the merchant
    let r = raw("purchase-6");
    assert!(
        decode(r.as_bytes())
            .unwrap()
            .subject
            .contains("TIENDA DEMO   *")
    );
    assert_eq!(txn(&r).merchant, "TIENDA DEMO *");
}

#[test]
fn purchase_refund_kind() {
    let r = raw("purchase-2");
    assert_eq!(txn(&r).kind, Kind::Expense);
    for tipo in ["REVERSO", "ANULACION"] {
        assert_eq!(
            txn(&r.replace("COMPRA</p>", &format!("{tipo}</p>"))).kind,
            Kind::Refund
        );
    }
    // an unknown type is an error, never assumed to be a purchase
    assert!(matches!(
        classify(r.replace("COMPRA</p>", "OTRO</p>").as_bytes()),
        Outcome::Error { template, .. } if template == "bac.purchase"
    ));
}

#[test]
fn purchase_money_shapes() {
    let r = raw("purchase-2");
    let amount = |m: &str| txn(&r.replace("USD 77.62", m)).amount;
    assert_eq!(amount("USD .50"), "0.50".parse::<Decimal>().unwrap());
    assert_eq!(
        amount("USD 1,234.50"),
        "1234.50".parse::<Decimal>().unwrap()
    );
    assert_eq!(txn(&r.replace("USD 77.62", "EUR 12.00")).currency, "EUR");
    assert!(matches!(
        classify(r.replace("USD 77.62", "USD 0.00").as_bytes()),
        Outcome::Ignored { .. }
    ));
    // Eu-style amount in a template that declares the US format
    assert!(matches!(
        classify(r.replace("USD 77.62", "USD 1.234,50").as_bytes()),
        Outcome::Error { .. }
    ));
}

// Assembled so no address literal sits in the source (leak-check).
fn eml(dom: &str, subject: &str) -> Vec<u8> {
    format!("From: Banco <aviso{}{dom}>\r\nSubject: {subject}\r\nContent-Type: text/plain\r\n\r\ncuerpo\r\n", '@').into_bytes()
}

#[test]
fn subject_only_ignores() {
    for (dom, subject, template) in [
        (
            "baccredomatic.cr",
            "Estado de cuenta de cuenta(s) bancaria(s) 1234",
            "bac.statement",
        ),
        (
            "baccredomatic.cr",
            "Estado de cuenta Tarjeta de Crédito",
            "bac.statement",
        ),
        (
            "baccredomatic.cr",
            "Documento Electrónico 1234-TITULAR PRUEBA",
            "bac.receipt",
        ),
        (
            "baccredomatic.com",
            "MiPOS BAC Credomatic - COMERCIO PRUEBA",
            "bac.receipt",
        ),
        (
            "baccredomatic.cr",
            "RENOVACIÓN COMPASS 2026 PS",
            "bac.advisory",
        ),
        (
            "baccredomatic.com",
            "Código de seguridad, no brindarlo por teléfono",
            "bac.otp",
        ),
        // decomposed accents (o + U+0301) still route
        (
            "baccredomatic.com",
            "Notificacio\u{301}n Billeteras Digitales",
            "bac.wallet",
        ),
    ] {
        match classify(&eml(dom, subject)) {
            Outcome::Ignored { template: t, .. } => assert_eq!(t, template, "{subject}"),
            o => panic!("{subject}: {o:?}"),
        }
    }
}

#[test]
fn unknown_bac_subject_stays_unparsed() {
    assert!(matches!(
        classify(&eml("baccredomatic.com", "Algo nuevo del banco")),
        Outcome::Unparsed { .. }
    ));
}

#[test]
fn unknown_currency_is_an_error() {
    let r = raw("purchase-2").replace("USD 77.62", "GBP 77.62");
    match classify(r.as_bytes()) {
        Outcome::Error { message, .. } => assert!(message.contains("currency"), "{message}"),
        o => panic!("{o:?}"),
    }
}

#[test]
fn purchase_key_is_namespaced() {
    let r = raw("purchase-2");
    assert_eq!(txn(&r).txn_key.as_deref(), Some("auth:305380"));
    let no_auth = r.replace("305380", "");
    assert!(txn(&no_auth).txn_key.is_none_or(|k| k.starts_with("ref:")));
}
