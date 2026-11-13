//! DAVIbank / Scotiabank templates against anonymized (and marked synthetic) mails in `tests/fixtures/davibank`;
//! expected values are in the `.expected.toml` beside each.
use bank_mail::parse::{Hint, Kind, Outcome, ParsedTxn, classify, decode};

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
fn scotiabank_and_davibank_same_template() {
    // the merger: one template set, two sender domains, same outcome
    for n in [
        "sinpe_out-1",
        "sinpe_in-1",
        "purchase-1",
        "card_payment-1",
        "account_alert-1",
        "account_alert-3",
        "service-1",
        "rejected-1",
    ] {
        let a = classify(&resend(n, "davibank.cr", |t| t.to_owned()));
        let b = classify(&resend(n, "scotiabank.com", |t| t.to_owned()));
        let c = classify(&resend(n, "estados.davibank.cr", |t| t.to_owned()));
        assert_eq!(a, b, "{n}");
        assert_eq!(a, c, "{n}");
        assert!(
            !matches!(a, Outcome::Unparsed { .. } | Outcome::Error { .. }),
            "{n}: {a:?}"
        );
    }
    // and the real Scotiabank-branded wording of the same shapes
    assert_eq!(txn(&raw("purchase-4")).template, "davibank.purchase");
    assert_eq!(txn(&raw("sinpe_out-2")).template, "davibank.sinpe.out");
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
}

#[test]
fn sinpe_direction_is_decided_by_the_body() {
    let out = txn(&raw("sinpe_out-1"));
    let inc = txn(&raw("sinpe_in-1"));
    assert_eq!((out.kind, inc.kind), (Kind::Expense, Kind::Income));
    assert_eq!(out.template, "davibank.sinpe.out");
    assert_eq!(inc.template, "davibank.sinpe.in");
    // same subject text and domain for both; both legs of one own-account transfer share the SINPE reference
    assert_eq!(
        decode(&raw("sinpe_out-1")).unwrap().subject,
        decode(&raw("sinpe_in-1")).unwrap().subject
    );
    assert_eq!(
        txn(&raw("sinpe_out-2")).txn_key,
        txn(&raw("sinpe_in-2")).txn_key
    );
    // the "pago inmediato" subject uses the outgoing wording
    assert_eq!(txn(&raw("sinpe_out-3")).kind, Kind::Expense);
    // a body that is neither sentence is an error, not a guess
    let r = resend("sinpe_out-1", "davibank.cr", |t| {
        t.replace("realizó una transacción", "hizo algo")
    });
    assert!(matches!(
        classify(&r),
        Outcome::Error { template, .. } if template == "davibank.sinpe.out"
    ));
}

#[test]
fn account_alert_shapes() {
    let credit = txn(&raw("account_alert-1"));
    let debit = txn(&raw("account_alert-4"));
    assert_eq!((credit.kind, debit.kind), (Kind::Income, Kind::Expense));
    assert_eq!(credit.hint, Hint::Account("5554".into()));
    // the Scotiabank layout prints the amount glued to the sentence dot ("USD 308.27.")
    assert_eq!(txn(&raw("account_alert-2")).amount.to_string(), "308.27");
    // neither "crédito" nor "débito": an error, never a transaction by default
    let r = resend("account_alert-1", "davibank.cr", |t| {
        t.replace("un crédito", "un ajuste")
    });
    assert!(matches!(
        classify(&r),
        Outcome::Error { template, .. } if template == "davibank.account"
    ));
    // a currency other than the declared two is an error too
    let r = resend("account_alert-1", "davibank.cr", |t| {
        t.replace("CRC", "XYZ")
    });
    assert!(matches!(classify(&r), Outcome::Error { .. }));
}

#[test]
fn card_payment_hint_is_the_card() {
    // the mail names the card that was paid and no source account
    let p = txn(&raw("card_payment-2"));
    assert_eq!(p.kind, Kind::CardPayment);
    assert_eq!(p.hint, Hint::Card("3333".into()));
    // no time in the body: the Date header (UTC) is the occurrence time
    assert_eq!(p.occurred_at.to_rfc3339(), "2023-12-14T00:33:15+00:00");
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
fn sinpe_rejection_only_in_the_banks_sentence() {
    for w in [
        "no fue procesada",
        "fue denegada",
        "fue rechazada",
        "NO FUE PROCES",
    ] {
        // phrase before the concept: rejected
        let r = resend("sinpe_out-1", "davibank.cr", |t| {
            t.replace("por concepto de", &format!("{w}, por concepto de"))
        });
        assert!(is_ignored(classify(&r), "davibank.rejected"), "{w}");
        // phrase inside a payer's concept: still money
        let r = resend("sinpe_in-1", "davibank.cr", |t| {
            t.replace("por concepto de", &format!("por concepto de {w}"))
        });
        assert_eq!(txn(&r).kind, Kind::Income, "{w}");
    }
}

#[test]
fn sinpe_both_directions_is_ambiguous() {
    let r = resend("sinpe_out-1", "davibank.cr", |t| {
        t.replace(
            "por concepto de",
            "envió una transacción SINPE a su cuenta, por concepto de",
        )
    });
    assert!(matches!(classify(&r), Outcome::Error { .. }));
}

#[test]
fn zero_amount_is_ignored() {
    let re =
        regex::Regex::new(r"(CRC|USD)\s+\d[\d,]*(?:\.\d+)?|monto de \d[\d,]*(?:\.\d+)?").unwrap();
    for n in ["purchase-1", "sinpe_out-1", "account_alert-1"] {
        // card/account mails print "CUR amount", SINPE prints "monto de amount CUR"
        let r = resend(n, "davibank.cr", |t| {
            re.replace(t, |c: &regex::Captures| match c.get(1) {
                Some(cur) => format!("{} 0.00", cur.as_str()),
                None => "monto de 0.00".to_owned(),
            })
            .into_owned()
        });
        assert!(
            matches!(classify(&r), Outcome::Ignored { reason, .. } if reason.contains("zero")),
            "{n}"
        );
    }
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
