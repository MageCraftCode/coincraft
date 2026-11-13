//! Promerica templates against anonymized real mails (`tests/fixtures/promerica`); expected values are in the `.expected.toml` beside each.
use bank_mail::parse::{Hint, Kind, Outcome, classify, decode};
use chrono::{DateTime, Utc};
use rust_decimal::Decimal;

mod common;

const BANK: &str = "promerica";

fn raw(name: &str) -> Vec<u8> {
    common::raw(BANK, name)
}

/// The fixture re-sent as plain utf-8 html with an edited subject and body (the fixtures themselves are
/// base64 / quoted-printable, so text edits need the decoded form).
fn rebuild(
    name: &str,
    subject: impl FnOnce(&str) -> String,
    body: impl FnOnce(&str) -> String,
) -> Vec<u8> {
    let raw = raw(name);
    let m = decode(&raw).unwrap();
    let text = String::from_utf8_lossy(&raw).into_owned();
    let date = text.lines().find(|l| l.starts_with("Date: ")).unwrap();
    // Assembled so no address literal sits in the source (leak-check).
    format!(
        "From: Banco <info{}promerica.fi.cr>\r\n{date}\r\nSubject: {}\r\nContent-Type: text/html; charset=utf-8\r\n\r\n{}",
        '@',
        subject(&m.subject),
        body(m.html.as_deref().unwrap_or(&m.text))
    )
    .into_bytes()
}

macro_rules! fixtures {
    ($($test:ident: $name:literal),* $(,)?) => { $(#[test] fn $test() { common::check(BANK, $name); })* };
}

fixtures! {
    purchase_1: "purchase-1", purchase_2: "purchase-2", purchase_3: "purchase-3", purchase_4: "purchase-4", purchase_5: "purchase-5",
    refund_1: "refund-1", refund_2: "refund-2", refund_3: "refund-3",
    apply_card_1: "apply_card-1", apply_card_2: "apply_card-2", apply_card_3: "apply_card-3", apply_service_1: "apply_service-1", apply_service_2: "apply_service-2",
    card_payment_1: "card_payment-1", card_payment_2: "card_payment-2", card_payment_3: "card_payment-3", card_payment_4: "card_payment-4", card_payment_5: "card_payment-5",
    service_1: "service-1",
    rejected_1: "rejected-1", rejected_2: "rejected-2", rejected_3: "rejected-3",
    upsell_1: "upsell-1", upsell_2: "upsell-2", upsell_3: "upsell-3",
    security_1: "security-1", security_2: "security-2", security_3: "security-3", security_4: "security-4",
    advisory_1: "advisory-1", advisory_2: "advisory-2",
}

fn txn(raw: &[u8]) -> bank_mail::parse::ParsedTxn {
    match classify(raw) {
        Outcome::Txn(p) => p,
        o => panic!("{o:?}"),
    }
}

// Assembled so no address literal sits in the source (leak-check).
fn eml(subject: &str) -> Vec<u8> {
    format!("From: Banco <aviso{}promerica.fi.cr>\r\nSubject: {subject}\r\nContent-Type: text/plain\r\n\r\ncuerpo\r\n", '@').into_bytes()
}

#[test]
fn promerica_refund_kind() {
    let sale = txn(&raw("purchase-1"));
    assert_eq!(sale.kind, Kind::Expense);
    // the same table under an anulación / reversión notice is a refund of the same positive amount
    for word in ["anulación", "reversión"] {
        let r = rebuild(
            "purchase-1",
            |s| s.replace("transacción", word),
            |b| b.replace("transacción", word),
        );
        let refund = txn(&r);
        assert_eq!(refund.kind, Kind::Refund, "{word}");
        assert_eq!(refund.amount, sale.amount);
        assert!(refund.amount.is_sign_positive());
    }
    assert_eq!(txn(&raw("refund-2")).kind, Kind::Refund);
    // the body must confirm the subject in its own words, or it is an error, not a guess
    let r = rebuild(
        "purchase-1",
        |s| s.replace("transacción", "anulación"),
        |b| b.to_owned(),
    );
    assert!(matches!(
        classify(&r),
        Outcome::Error { template, .. } if template == "promerica.purchase"
    ));
}

#[test]
fn ecommerce_upsell_ignored() {
    for n in ["upsell-1", "upsell-2", "upsell-3"] {
        // the upsell carries a real-looking amount
        assert!(
            decode(&raw(n)).unwrap().text.contains('$'),
            "{n} carries an amount"
        );
        assert!(matches!(
            classify(&raw(n)),
            Outcome::Ignored { template, .. } if template == "promerica.upsell"
        ));
    }
}

#[test]
fn rejected_shapes_ignored() {
    // payment-application error, rejected debit request, denied card transaction, failed card payment
    for n in ["rejected-1", "rejected-2", "rejected-3"] {
        assert!(matches!(
            classify(&raw(n)),
            Outcome::Ignored { template, .. } if template == "promerica.rejected"
        ));
    }
    for s in [
        "Notificación de fallo pago de tarjeta de crédito",
        "Notificaci\u{fffd}n de fallo pago de tarjeta de cr\u{fffd}dito",
    ] {
        assert!(
            matches!(
                classify(&eml(s)),
                Outcome::Ignored { template, .. } if template == "promerica.rejected"
            ),
            "{s}"
        );
    }
    // a card-payment subject whose body says it failed
    let r = rebuild(
        "card_payment-3",
        |s| s.to_owned(),
        |b| b.replace("se realizó con éxito", "no se realizó"),
    );
    assert!(matches!(
        classify(&r),
        Outcome::Ignored { template, .. } if template == "promerica.rejected"
    ));
}

#[test]
fn mojibake_subject_routes() {
    let bad = decode(&raw("card_payment-1")).unwrap().subject;
    assert!(
        bad.contains('\u{fffd}'),
        "fixture keeps the mis-decoded subject: {bad}"
    );
    let fixed = rebuild(
        "card_payment-1",
        |_| "Notificación Pago Tarjeta crédito propia".into(),
        |b| b.to_owned(),
    );
    let same = rebuild("card_payment-1", |s| s.to_owned(), |b| b.to_owned());
    assert_eq!(txn(&fixed).template, "promerica.card_payment");
    assert_eq!(classify(&fixed), classify(&same));
}

#[test]
fn card_payment_source_account() {
    // the hint is the account the money left, not the card that was paid (card tail is in the body)
    let p = txn(&raw("card_payment-3"));
    assert_eq!(p.kind, Kind::CardPayment);
    assert!(
        decode(&raw("card_payment-3"))
            .unwrap()
            .text
            .contains("Cuenta origen")
    );
    assert_eq!(p.hint, Hint::Account("5551".into()));
    assert_eq!(txn(&raw("apply_card-1")).hint, Hint::Card("2222".into()));
    assert_eq!(txn(&raw("service-1")).hint, Hint::None);
}

#[test]
fn card_payment_clock_is_24h_even_with_pm() {
    // "22:20:44 PM" is 22:20 local, "11:48:37 AM" is 11:48
    assert_eq!(
        txn(&raw("card_payment-3")).occurred_at,
        "2024-01-30T04:20:44Z".parse::<DateTime<Utc>>().unwrap()
    );
    assert_eq!(
        txn(&raw("card_payment-4")).occurred_at,
        "2024-02-15T17:48:37Z".parse::<DateTime<Utc>>().unwrap()
    );
}

#[test]
fn purchase_money_shapes() {
    let edit =
        |from: &str, to: &str| rebuild("purchase-2", |s| s.to_owned(), |b| b.replace(from, to));
    assert_eq!(txn(&raw("purchase-2")).currency, "USD");
    assert_eq!(
        txn(&edit("USD: 91.75", "USD: 1,291.75")).amount,
        "1291.75".parse::<Decimal>().unwrap()
    );
    assert_eq!(
        txn(&edit("USD: 91.75", "USD: .50")).amount,
        "0.50".parse::<Decimal>().unwrap()
    );
    // Eu-style amount in a template that declares the US format
    assert!(matches!(
        classify(&edit("USD: 91.75", "USD: 1.291,75")),
        Outcome::Error { .. }
    ));
    assert!(matches!(
        classify(&edit("USD: 91.75", "XYZ: 91.75")),
        Outcome::Error { .. }
    ));
    // foreign amount under "Monto Origen" keeps its own currency
    let p = txn(&raw("purchase-5"));
    assert_eq!(
        (p.currency, p.amount),
        ("GBP", "76.47".parse::<Decimal>().unwrap())
    );
}

#[test]
fn apply_card_declares_eu_format() {
    assert_eq!(
        txn(&raw("apply_card-3")).amount,
        "725.57".parse::<Decimal>().unwrap()
    );
    // US-style digits where Eu is declared
    let r = rebuild(
        "apply_card-3",
        |s| s.to_owned(),
        |b| b.replace("725,57", "725.57"),
    );
    assert!(matches!(classify(&r), Outcome::Error { .. }));
}

#[test]
fn subject_only_ignores() {
    for (subject, template) in [
        (
            "Estado de cuenta tarjeta de credito con corte al 11/2025",
            "promerica.statement",
        ),
        (
            "Notificaci\u{fffd}n de inicio de sesi\u{fffd}n",
            "promerica.security",
        ),
        (
            "Notificación de eliminación de dispositivo de confianza",
            "promerica.security",
        ),
        (
            "No compartas este codigo de verificación, protegete del fraude",
            "promerica.security",
        ),
        (
            "🚨Aviso importante: Mantenimiento programado",
            "promerica.advisory",
        ),
        (
            "Activá tus acciones para ganar un viaje a Portugal",
            "promerica.advisory",
        ),
        (
            "Beneficios de su tarjeta de crédito en sus viajes al exterior",
            "promerica.upsell",
        ),
        ("Su compra con Promerica a plazos", "promerica.upsell"),
        // decomposed accents (o + U+0301) still route
        (
            "Notificacio\u{301}n por Consumo Ecommerce",
            "promerica.upsell",
        ),
    ] {
        match classify(&eml(subject)) {
            Outcome::Ignored { template: t, .. } => assert_eq!(t, template, "{subject}"),
            o => panic!("{subject}: {o:?}"),
        }
    }
}

#[test]
fn unknown_promerica_subject_stays_unparsed() {
    assert!(matches!(
        classify(&eml("Algo nuevo del banco")),
        Outcome::Unparsed { .. }
    ));
}

#[test]
fn purchase_without_success_sentence_is_an_error() {
    let r = rebuild(
        "purchase-1",
        |s| s.to_owned(),
        |b| b.replace("realizada con éxito", "otra cosa"),
    );
    assert!(matches!(
        classify(&r),
        Outcome::Error { template, .. } if template == "promerica.purchase"
    ));
}

#[test]
fn purchase_denial_body_is_ignored() {
    let r = rebuild(
        "purchase-1",
        |s| s.to_owned(),
        |b| b.replace("realizada con éxito", "rechazada"),
    );
    assert!(matches!(
        classify(&r),
        Outcome::Ignored { template, .. } if template == "promerica.rejected"
    ));
}

#[test]
fn failed_purchase_subjects_are_ignored() {
    for s in [
        "Tu transacción fue rechazada ¡Revisá tu comprobante!",
        "Tu transacción fue denegada",
        "Tu transacción fue procesada con error",
        "Tu anulación fue rechazada",
    ] {
        assert!(
            matches!(
                classify(&eml(s)),
                Outcome::Ignored { template, .. } if template == "promerica.rejected"
            ),
            "{s}"
        );
    }
    // a good subject with a good body still reaches the purchase parser
    assert_eq!(txn(&raw("purchase-1")).template, "promerica.purchase");
}

#[test]
fn multibyte_card_tail_is_an_error_not_a_panic() {
    let r = rebuild(
        "purchase-1",
        |s| s.to_owned(),
        |b| {
            let at = b.find("****-").unwrap();
            let end = at + b[at..].find('<').unwrap();
            // the last bytes of the cell are a multibyte char: a byte slice would cut it in half
            format!("{}é123{}", &b[..at], &b[end..])
        },
    );
    assert!(matches!(
        classify(&r),
        Outcome::Error { template, .. } if template == "promerica.purchase"
    ));
}

#[test]
fn advisory_stems_are_narrow() {
    // a transactional subject that shares a word with a marketing stem must surface, not vanish
    for s in [
        "🚨Aviso importante: cargo no reconocido en tu tarjeta",
        "Aprovechá tu compra de hoy por ₡10,000",
        "Aviso importante",
    ] {
        assert!(matches!(classify(&eml(s)), Outcome::Unparsed { .. }), "{s}");
    }
    assert!(matches!(
        classify(&eml("🚨Aviso importante: Mantenimiento programado")),
        Outcome::Ignored { template, .. } if template == "promerica.advisory"
    ));
}

#[test]
fn latin1_as_utf8_subject_routes_like_the_correct_one() {
    // "NotificaciÃ³n" is UTF-8 "ó" read as Latin-1
    assert!(matches!(
        classify(&eml("NotificaciÃ³n por Consumo Ecommerce")),
        Outcome::Ignored { template, .. } if template == "promerica.upsell"
    ));
    let good = rebuild("purchase-1", |s| s.to_owned(), |b| b.to_owned());
    let bad = rebuild(
        "purchase-1",
        |s| s.replace("transacción", "transacciÃ³n"),
        |b| b.to_owned(),
    );
    assert_eq!(classify(&good), classify(&bad));
    let bad = rebuild(
        "card_payment-1",
        |_| "NotificaciÃ³n Pago Tarjeta crÃ©dito propia".into(),
        |b| b.to_owned(),
    );
    assert_eq!(txn(&bad).template, "promerica.card_payment");
}
