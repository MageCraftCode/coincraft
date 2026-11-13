//! Promerica templates. Routing is sender domain + subject (accents folded so a mis-decoded `�` still
//! matches); the body decides the shape. Failed, rejected and upsell mails carry amounts but are `Ignored`.
use super::common::{MONTHS, err, lead_zero, ws};
use super::{
    Format, Hint, Kind, Mail, Outcome, ParsedTxn, Template, labelled, local_dt, parse_money,
};
use regex::Regex;
use std::sync::LazyLock;

const DOM: &str = "promerica.fi.cr";

/// Some Promerica subjects arrive with `U+FFFD` in place of the accented letter.
fn fold(pattern: &str) -> String {
    pattern
        .chars()
        .map(|c| match c {
            'á' | 'é' | 'í' | 'ó' | 'ú' | 'ñ' => format!("[{c}\u{fffd}]"),
            c => c.to_string(),
        })
        .collect()
}

pub fn templates() -> Vec<Template> {
    let mut v = Vec::new();
    let mut add = |id, subject: &str, parse: fn(&Mail) -> Outcome| {
        v.push(Template {
            id,
            domain: DOM,
            subject: Regex::new(&fold(subject)).expect("static regex"),
            parse,
        });
    };
    // first match wins: a failed purchase notice must not reach the purchase parser
    add(
        "promerica.rejected",
        r"^Tu (?:transacción|anulación|reversión) fue (?:rechazada|denegada|procesada\b.*(?:error|rechaz|deneg))",
        ignore!(
            "promerica.rejected",
            "failed, rejected or denied operation; no money moved"
        ),
    );
    add(
        "promerica.purchase",
        "^Tu (?:transacción|anulación|reversión) fue procesada",
        purchase,
    );
    add("promerica.apply.card", "^Aplicación de Transacción", apply);
    add(
        "promerica.apply.service",
        "^Notificación Aplicación Transacción",
        apply_service,
    );
    add(
        "promerica.card_payment",
        "^(?:Notificación Pago Tarjeta|Pago de tarjeta de crédito exitoso)",
        card_payment,
    );
    add(
        "promerica.service",
        "^Notificación pago de servicios exitoso",
        service,
    );
    add(
        "promerica.rejected",
        "^(?:Notificacion Rechazo DTR|Notificación Error$|Detalle de denegación|Notificación de fallo)",
        ignore!(
            "promerica.rejected",
            "failed, rejected or denied operation; no money moved"
        ),
    );
    add(
        "promerica.upsell",
        "^(?:Notificación por Consumo Ecommerce|Su compra con Promerica a plazos|Beneficios de su tarjeta de crédito en sus viajes)",
        ignore!(
            "promerica.upsell",
            "installment offer for a purchase notified elsewhere; not a movement"
        ),
    );
    add(
        "promerica.security",
        "^(?:Notificación de inicio (?:de )?sesión|No compart(?:a|á)s este c(?:o|ó)digo|Notificación de eliminación de dispositivo)",
        ignore!(
            "promerica.security",
            "login, one-time code or device notice; no money movement"
        ),
    );
    add(
        "promerica.statement",
        "^Estado de cuenta",
        ignore!(
            "promerica.statement",
            "account statement; statements are not movements"
        ),
    );
    add(
        "promerica.advisory",
        r"^\P{L}*(?:Aviso importante: Mantenimiento programado|Activá tus acciones para ganar un viaje|Tres puntos para reconocer una llamada|Tenemos cambios que contarte|Sostenibilidad para la innovación|Reconocé las señales antes de actuar|Nuestra imagen cambió, nuestra esencia|Hicimos cambios pensando en vos|Felicidades le desea Banco Promerica|Conocé a Stela, tu nueva asistente|Automatizá tus pagos de servicios|Aprovechá la preventa exclusiva|Aprovechá el \d+% OFF para volar|Aprovechá ₡[\d,]+ disponibles para imprevistos|Participá por entradas para el Festival|Abrí tu cuenta desde la Banca WEB|Tu asistencia está a un mensaje de distancia|La seguridad también es parte del regalo|Personalizá el PIN de tu tarjeta|Sabés qué es el SIM Swapping)",
        ignore!(
            "promerica.advisory",
            "marketing, maintenance or fraud-awareness mail; no money movement"
        ),
    );
    v
}

fn currency(s: &str) -> Option<&'static str> {
    match s {
        "CRC" | "COLONES" => Some("CRC"),
        "USD" | "DOLARES" => Some("USD"),
        "EUR" => Some("EUR"),
        "GBP" => Some("GBP"),
        _ => None,
    }
}

/// A debit/credit-card or card-payment txn; every Promerica template is Costa Rica local time, US format
/// unless it says otherwise.
#[allow(clippy::too_many_arguments)]
fn txn(
    template: &'static str,
    kind: Kind,
    hint: Hint,
    amount: &str,
    format: Format,
    cur: &str,
    occurred_at: Option<chrono::DateTime<chrono::Utc>>,
    merchant: &str,
    key: Option<String>,
) -> Outcome {
    let Some(amount) = parse_money(amount, format) else {
        return err(template, "amount not in the declared format");
    };
    let Some(currency) = currency(cur) else {
        return err(template, "unknown currency");
    };
    let Some(occurred_at) = occurred_at else {
        return err(template, "no readable date");
    };
    Outcome::Txn(ParsedTxn {
        template: template.into(),
        kind,
        bank: "Promerica".into(),
        hint,
        amount,
        currency,
        occurred_at,
        merchant: merchant.to_owned(),
        payer: None,
        txn_key: key,
        instrument: None,
    })
}

fn purchase(m: &Mail) -> Outcome {
    const T: &str = "promerica.purchase";
    static MONTO: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^([A-Z]{3}): ([\d.,]+)$").expect("static regex"));
    static FECHA: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(\d{1,2}) (\p{L}{3}) (\d{4}) / (\d{1,2}:\d{2})$").expect("static regex")
    });
    let word = ["transacción", "anulación", "reversión"]
        .into_iter()
        .find(|w| m.subject.contains(w))
        .or_else(|| {
            // mis-decoded accent: the first letters still tell
            ["transacci", "anulaci", "reversi"]
                .into_iter()
                .find(|w| m.subject.contains(w))
        })
        .unwrap_or("");
    // kind from the subject, and the body must say the same thing in its own words
    let (kind, said) = if word.starts_with("transacci") {
        (Kind::Expense, "Tu transacción fue realizada con éxito")
    } else if word.starts_with("anulaci") {
        (Kind::Refund, "Tu anulación fue realizada con éxito")
    } else {
        (Kind::Refund, "Tu reversión fue realizada con éxito")
    };
    let body = ws(&m.text);
    if ["rechazad", "denegad"].iter().any(|w| body.contains(w)) {
        return Outcome::Ignored {
            template: "promerica.rejected".into(),
            reason: "failed, rejected or denied operation; no money moved".into(),
        };
    }
    if !body.contains(said) {
        return err(T, "body does not confirm the subject");
    }
    let Some(html) = &m.html else {
        return err(T, "no html body");
    };
    let rows = labelled(
        html,
        &[
            "Comercio",
            "Fecha/hora",
            "Número de tarjeta",
            "Número de autorización",
            "Número de referencia",
            "Monto",
            "Monto Origen",
        ],
    );
    let Some(merchant) = rows.get("Comercio").filter(|c| !c.is_empty()) else {
        return err(T, "missing Comercio");
    };
    let Some(mc) = rows
        .get("Monto")
        .or(rows.get("Monto Origen"))
        .and_then(|v| MONTO.captures(v))
    else {
        return err(T, "unreadable Monto");
    };
    let amt = lead_zero(&mc[2]);
    let Some(fc) = rows.get("Fecha/hora").and_then(|v| FECHA.captures(v)) else {
        return err(T, "unreadable Fecha/hora");
    };
    let Some(month) = MONTHS.iter().position(|x| x.eq_ignore_ascii_case(&fc[2])) else {
        return err(T, "unknown month");
    };
    let Some(card) = rows
        .get("Número de tarjeta")
        .and_then(|c| c.get(c.len().checked_sub(4)?..))
        .filter(|t| t.bytes().all(|b| b.is_ascii_digit()))
    else {
        return err(T, "no card tail");
    };
    let key = [
        ("Número de referencia", "ref"),
        ("Número de autorización", "auth"),
    ]
    .iter()
    .find_map(|(l, ns)| {
        rows.get(l)
            .filter(|v| !v.is_empty())
            .map(|v| format!("{ns}:{v}"))
    });
    txn(
        T,
        kind,
        Hint::Card(card.to_owned()),
        &amt,
        Format::Us,
        &mc[1],
        local_dt(&format!("{}/{}/{}", &fc[1], month + 1, &fc[3]), &fc[4]),
        merchant,
        key,
    )
}

/// Two shapes under one subject: a payment applied to a card (the card tail is the only account named; no
/// source account in this mail, EU amount) and a utility payment applied (no account at all, US amount).
fn apply(m: &Mail) -> Outcome {
    const T: &str = "promerica.apply.card";
    static RE: LazyLock<[Regex; 2]> = LazyLock::new(|| {
        [
            Regex::new(r"el pago .+? \d{3}\*+ ?(\d{4}) con el número de referencia (\d+) por un monto de ([\d.,]+) (COLONES|DOLARES)[A-Z ]*, ha sido aplicada con éxito").expect("static regex"),
            Regex::new(r"el pago .+? de la compañía (.+?) #\d+ con el número de referencia (\d+) por un monto de ([\d.,]+) (COLONES|DOLARES)[A-Z ]*, ha sido aplicada con éxito").expect("static regex"),
        ]
    });
    let t = ws(&m.text);
    if let Some(c) = RE[0].captures(&t) {
        return txn(
            T,
            Kind::CardPayment,
            Hint::Card(c[1].to_owned()),
            &c[3],
            Format::Eu,
            &c[4],
            m.sent,
            "Pago de tarjeta de crédito",
            Some(format!("ref:{}", &c[2])),
        );
    }
    let Some(c) = RE[1].captures(&t) else {
        return err(T, "payment sentence not found");
    };
    txn(
        "promerica.apply.service",
        Kind::Expense,
        Hint::None,
        &c[3],
        Format::Us,
        &c[4],
        m.sent,
        &c[1],
        Some(format!("ref:{}", &c[2])),
    )
}

fn apply_service(m: &Mail) -> Outcome {
    const T: &str = "promerica.apply.service";
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"por un monto de ([\d.,]+) (COLONES|DOLARES)[A-Z ]*? de su cuenta \d{3}\*+ ?(\d{4}) a nombre de .+?, por concepto de (.+?) ha sido aplicada con éxito\..*?El número de comprobante es (\d+)").expect("static regex")
    });
    let t = ws(&m.text);
    let Some(c) = RE.captures(&t) else {
        return err(T, "transaction sentence not found");
    };
    txn(
        T,
        Kind::Expense,
        Hint::Card(c[3].to_owned()),
        &c[1],
        Format::Us,
        &c[2],
        m.sent,
        &c[4],
        Some(format!("ref:{}", &c[5])),
    )
}

/// Card paid by funds request from another account: the hint is that source account's tail.
fn card_payment(m: &Mail) -> Outcome {
    const T: &str = "promerica.card_payment";
    static RE: LazyLock<[Regex; 5]> = LazyLock::new(|| {
        [
            Regex::new(r"(?:Debitado de la cuenta|Cuenta origen) ?: ?CR\d*?(\d{4})\b")
                .expect("static regex"),
            Regex::new(r"(?:Monto ?: |un monto de )([\d.,]+) ([A-Z]{3})\b").expect("static regex"),
            Regex::new(r"Fecha/Hora ?: ?(\d{2}/\d{2}/\d{4}) (\d{1,2}:\d{2}:\d{2}) ?([AP]M)")
                .expect("static regex"),
            Regex::new(r"Referencia SINPE ?: ?(\d+)").expect("static regex"),
            Regex::new(r"Referencia ?: ?(\d+)").expect("static regex"),
        ]
    });
    let t = ws(&m.text);
    if t.contains("no se realizó") || t.contains("Ha ocurrido un error") {
        return Outcome::Ignored {
            template: "promerica.rejected".into(),
            reason: "failed card payment; no money moved".into(),
        };
    }
    if !(t.contains("ha sido realizado con éxito") || t.contains("se realizó con éxito")) {
        return err(T, "success sentence not found");
    }
    let (Some(a), Some(mo), Some(d)) = (RE[0].captures(&t), RE[1].captures(&t), RE[2].captures(&t))
    else {
        return err(T, "missing account, amount or date");
    };
    // a 24 h clock sometimes carries a stray AM/PM ("22:20 PM", "00:59 AM"); the hour alone is then unambiguous
    let clock = if d[2]
        .split(':')
        .next()
        .and_then(|h| h.parse::<u32>().ok())
        .is_none_or(|h| h > 12 || h == 0)
    {
        d[2].to_owned()
    } else {
        format!("{} {}", &d[2], &d[3])
    };
    let key = RE[3]
        .captures(&t)
        .map(|c| c[1].to_owned())
        .or_else(|| RE[4].captures(&t).map(|c| format!("ref:{}", &c[1])));
    txn(
        T,
        Kind::CardPayment,
        Hint::Account(a[1].to_owned()),
        &mo[1],
        Format::Us,
        &mo[2],
        local_dt(&d[1], &clock),
        "Pago de tarjeta de crédito",
        key,
    )
}

/// Utility payment; the mail names no account, so the hint is empty.
fn service(m: &Mail) -> Outcome {
    const T: &str = "promerica.service";
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"ha sido aplicado con éxito \. Compañía: (.+?) Número: \S+ Nº de referencia: (\d+) Monto: ([\d.,]+) ([A-Z]{3})").expect("static regex")
    });
    let t = ws(&m.text);
    let Some(c) = RE.captures(&t) else {
        return err(T, "service payment sentence not found");
    };
    txn(
        T,
        Kind::Expense,
        Hint::None,
        &c[3],
        Format::Us,
        &c[4],
        m.sent,
        &c[1],
        Some(format!("ref:{}", &c[2])),
    )
}
