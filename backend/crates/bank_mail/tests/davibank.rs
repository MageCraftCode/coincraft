//! DAVIbank / Scotiabank templates against anonymized (and marked synthetic) mails in `tests/fixtures/davibank`;
//! expected values are in the `.expected.toml` beside each.
use bank_mail::parse::{Hint, Outcome, ParsedTxn, classify, decode};

mod common;

const BANK: &str = "davibank";

fn raw(name: &str) -> Vec<u8> {
    common::raw(BANK, name)
}

macro_rules! fixtures {
    ($($test:ident: $name:literal),* $(,)?) => { $(#[test] fn $test() { common::check(BANK, $name); })* };
}

fixtures! {
    sinpe_out_1: "sinpe_out-1", sinpe_out_2: "sinpe_out-2", sinpe_out_3: "sinpe_out-3",
    sinpe_in_1: "sinpe_in-1", sinpe_in_2: "sinpe_in-2",
    purchase_1: "purchase-1", purchase_2: "purchase-2", purchase_3: "purchase-3", purchase_4: "purchase-4",
    card_payment_1: "card_payment-1", card_payment_2: "card_payment-2", card_payment_3: "card_payment-3",
    account_alert_1: "account_alert-1", account_alert_2: "account_alert-2", account_alert_3: "account_alert-3",
    account_alert_4: "account_alert-4", account_alert_5: "account_alert-5",
    service_1: "service-1", service_2: "service-2",
    rejected_1: "rejected-1", rejected_2: "rejected-2", rejected_3: "rejected-3", failed_1: "failed-1", returned_1: "returned-1",
    debit_received_1: "debit_received-1",
    security_1: "security-1", security_2: "security-2",
}

fn txn(raw: &[u8]) -> ParsedTxn {
    match classify(raw) {
        Outcome::Txn(p) => p,
        o => panic!("{o:?}"),
    }
}

// Assembled so no address literal sits in the source (leak-check).
fn mail(dom: &str, subject: &str, body: &str) -> Vec<u8> {
    mail_at(dom, "Date: Mon, 01 Dec 2025 12:00:00 -0600", subject, body)
}

fn mail_at(dom: &str, date: &str, subject: &str, body: &str) -> Vec<u8> {
    format!(
        "From: Banco <aviso{}{dom}>\r\n{date}\r\nSubject: {subject}\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{body}\r\n",
        '@'
    )
    .into_bytes()
}

/// The fixture's subject and text, re-sent from another sender domain with an optionally edited body.
fn resend(name: &str, dom: &str, body: impl FnOnce(&str) -> String) -> Vec<u8> {
    let m = decode(&raw(name)).unwrap();
    let text = String::from_utf8_lossy(&raw(name)).into_owned();
    let date = text.lines().find(|l| l.starts_with("Date: ")).unwrap();
    mail_at(dom, date, &m.subject, &body(&m.text))
}

fn is_ignored(o: Outcome, template: &str) -> bool {
    matches!(o, Outcome::Ignored { template: t, .. } if t == template)
}

#[test]
fn rejected_and_failed_with_amount_are_ignored() {
    for n in [
        "rejected-1",
        "rejected-2",
        "rejected-3",
        "failed-1",
        "returned-1",
    ] {
        assert!(is_ignored(classify(&raw(n)), "davibank.rejected"), "{n}");
    }
    // a rejected debit carries an amount and the sentence of a transfer: still never a txn
    assert!(
        decode(&raw("rejected-1"))
            .unwrap()
            .text
            .contains("1,000.00 USD")
    );
    // a success subject whose body says it was not processed
    let r = resend("sinpe_out-1", "davibank.cr", |t| {
        t.replace(
            "le comunica que usted realizó una transacción SINPE",
            "le informa que su transacción SINPE",
        )
        .replace("por concepto de", "no fue procesada, por concepto de")
    });
    assert!(is_ignored(classify(&r), "davibank.rejected"));
    // the same subject with a success body is no longer read by a built-in
    assert!(matches!(
        classify(&raw("sinpe_out-1")),
        Outcome::Unparsed { .. }
    ));
}

#[test]
fn purchase_money_and_additional_card() {
    assert_eq!(txn(&raw("purchase-1")).amount.to_string(), "1574.82");
    assert_eq!(txn(&raw("purchase-2")).currency, "USD");
    assert_eq!(txn(&raw("purchase-3")).hint, Hint::Card("8888".into()));
    // a purchase that was not approved moves no money
    let r = resend("purchase-1", "davibank.cr", |t| {
        t.replace("fue aprobada", "fue rechazada")
    });
    assert!(is_ignored(classify(&r), "davibank.rejected"));
    let r = resend("purchase-1", "davibank.cr", |t| {
        t.replace("fue aprobada", "fue algo")
    });
    assert!(matches!(
        classify(&r),
        Outcome::Error { template, .. } if template == "davibank.purchase"
    ));
}

#[test]
fn subject_only_ignores() {
    for (s, t) in [
        (
            "Estado de cuenta de su tarjeta de Crédito DaVIbank",
            "davibank.statement",
        ),
        (
            "Estimado cliente, adjunto encontrara su estado de cuenta al 11/28/2025",
            "davibank.statement",
        ),
        (
            "Estimado cliente, adjunto encontrara su estado de cuenta al 11/28/2025, de operaciones de crédito y (o) arrendamiento",
            "davibank.statement",
        ),
        (
            "Inicio de sesión en canales digitales DAVIbank",
            "davibank.security",
        ),
        (
            "Notificación de inicio de sesión en Banca Móvil",
            "davibank.security",
        ),
        ("Notificación de Token iniciado", "davibank.security"),
        (
            "Notificación de Token Personas activado",
            "davibank.security",
        ),
        (
            "Notificación de Inclusión de nuevo favorito",
            "davibank.security",
        ),
        (
            "Su tarjeta ha sido activada en la billetera",
            "davibank.security",
        ),
        (
            "Su tarjeta ha sido desactivada en la billetera",
            "davibank.security",
        ),
        ("Informe de su trámite", "davibank.servicing"),
        ("Notificación de desembolso", "davibank.servicing"),
        ("SEGUIMIENTO DE CASO CIF 1", "davibank.servicing"),
        (
            "RE: [External] Re: SEGUIMIENTO DE CASO CIF 1",
            "davibank.servicing",
        ),
        (
            "Recordatorio : Valoramos su opinión – solo le tomará unos minutos",
            "davibank.servicing",
        ),
        ("Recepción de débito en tiempo real", "davibank.mirror"),
        ("Notificación de transferencia SINPE", "davibank.mirror"),
        ("Rechazo de débito en tiempo real", "davibank.rejected"),
        ("Transferencia fallida", "davibank.rejected"),
        ("Devolución de débito directo", "davibank.rejected"),
        (
            "OFERTA ESPECIAL FINANCIAMIENTO DAVIBANK 2",
            "davibank.advisory",
        ),
        (
            "¡Solicita tu préstamo personal preaprobado!",
            "davibank.advisory",
        ),
        (
            "Tarjeta preaprobada Visa Infinite + premios",
            "davibank.advisory",
        ),
        ("Expoconstruccion", "davibank.advisory"),
    ] {
        for dom in ["davibank.cr", "scotiabank.com"] {
            assert!(
                is_ignored(classify(&mail(dom, s, "cuerpo")), t),
                "{dom}: {s}"
            );
        }
    }
}

#[test]
fn unknown_davibank_subject_stays_unparsed() {
    // no catch-all: a new subject, or one that shares a word with a template, surfaces
    for s in [
        "Alerta de seguridad en su cuenta",
        "Alertas nuevas DAVIbank Costa Rica",
        "Envío exitoso de algo nuevo",
        "Aviso importante: cargo no reconocido",
        "Oferta nueva cuenta",
    ] {
        assert!(
            matches!(
                classify(&mail("davibank.cr", s, "cuerpo")),
                Outcome::Unparsed { .. }
            ),
            "{s}"
        );
    }
}

#[test]
fn service_payment_has_no_account() {
    let p = txn(&raw("service-2"));
    assert_eq!(p.hint, Hint::None);
    assert_eq!(p.currency, "CRC");
    assert!(p.merchant.starts_with("INSTITUTO ELECTRICO PRUEBA"));
    // the dash layout and the plain layout give the same amount
    assert_eq!(txn(&raw("service-1")).amount, p.amount);
}

#[test]
fn money_subjects_next_to_ignore_stems_stay_unparsed() {
    for s in [
        "Notificación de transferencia SINPE Móvil recibida",
        "Recepción de débito en tiempo real adicional",
        "Notificación de desembolso de préstamo",
        "Desembolso de préstamo",
        "Crédito a su cuenta",
        "SINPE Móvil recibido",
    ] {
        assert!(
            matches!(
                classify(&mail("davibank.cr", s, "cuerpo")),
                Outcome::Unparsed { .. }
            ),
            "{s}"
        );
    }
}

#[test]
fn sender_domain_case_is_ignored() {
    let a = classify(&raw("purchase-1"));
    let r = resend("purchase-1", "DAVIBANK.CR", |t| t.to_owned());
    let r2 = resend("purchase-1", "Estados.Scotiabank.COM", |t| t.to_owned());
    assert_eq!(format!("{a:?}"), format!("{:?}", classify(&r)));
    assert_eq!(format!("{a:?}"), format!("{:?}", classify(&r2)));
}
