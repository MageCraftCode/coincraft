//! BAC Credomatic templates. Routing is sender domain + subject; the body decides between shapes of one
//! subject. Rejected/failed shapes and non-movements are `Ignored` with a reason, never silently dropped.
use super::common::{MONTHS, err, lead_zero, ws};
use super::{
    Format, Hint, Kind, Mail, Outcome, ParsedTxn, Template, labelled, local_dt, parse_money,
};
use regex::Regex;
use std::sync::LazyLock;

/// Card-notification and SINPE senders.
const NOTIFY: [&str; 2] = ["notificacionesbaccr.com", "baccredomatic.cr"];
const COM: [&str; 1] = ["baccredomatic.com"];
const CR: [&str; 1] = ["baccredomatic.cr"];

pub fn templates() -> Vec<Template> {
    let mut v = Vec::new();
    let mut add = |id, doms: &[&'static str], subject: &str, parse: fn(&Mail) -> Outcome| {
        for &domain in doms {
            v.push(Template {
                id,
                domain,
                subject: Regex::new(subject).expect("static regex"),
                parse,
            });
        }
    };
    add(
        "bac.purchase",
        &NOTIFY,
        "^Notificación de transacción ",
        purchase,
    );
    // The SINPE subject is "Notificación de Transferencia" with a reference glued on, or "... SINPE Tiempo Real ...".
    add(
        "bac.sinpe",
        &NOTIFY,
        r"^Notificación (?:de )?Transferencia(?: SINPE|\d|$)",
        sinpe,
    );
    add(
        "bac.transfer.in",
        &COM,
        "^Notificación de transferencia de:",
        transfer_in,
    );
    add("bac.transfer.out", &COM, "^Transferencia$", transfer_out);
    add(
        "bac.transfer.copy",
        &COM,
        "^Notificación de Transferencia$",
        ignore!(
            "bac.transfer.copy",
            "recipient copy of a transfer the user sent; the outgoing notice carries the movement"
        ),
    );
    add(
        "bac.otp",
        &COM,
        "^Código (?:de verificación|Verificación de Compra|de seguridad)",
        ignore!(
            "bac.otp",
            "one-time code or pre-authorisation; the real notification follows"
        ),
    );
    add(
        "bac.security",
        &COM,
        r"^(?:Código BAC se activó|Nuevo inicio de sesión|Inicio de sesión identificado|Cambio de contraseña|Cambio de datos personales|Registro de favorito|Creación de retiro sin tarjeta|Notificación de calendarizador|(?:La|Su) solicitud\b.* ha sido (?:creada|resuelta))",
        ignore!(
            "bac.security",
            "login, profile, scheduling or service-request notice; no money movement"
        ),
    );
    add(
        "bac.wallet",
        &COM,
        "^Notificación Billeteras Digitales",
        ignore!("bac.wallet", "digital wallet enrolment; no money movement"),
    );
    let advisory = ignore!(
        "bac.advisory",
        "advisory or marketing mail; no money movement"
    );
    add(
        "bac.advisory",
        &COM,
        "^(?:Asesoría Financiera|Beneficio |Alerta sobre|Solicitud para su consentimiento)",
        advisory,
    );
    add(
        "bac.advisory",
        &CR,
        "^(?:RE: )?(?:Actualización de datos|RENOVACIÓN COMPASS)",
        advisory,
    );
    add(
        "bac.receipt",
        &COM,
        "^(?:BAC Credomatic - Comprobante de Redención|MiPOS BAC Credomatic)",
        ignore!(
            "bac.receipt",
            "receipt of a movement imported elsewhere or merchant-side; not a purchase"
        ),
    );
    add(
        "bac.receipt",
        &CR,
        "^Documento Electrónico",
        ignore!("bac.receipt", "electronic invoice; no money movement"),
    );
    add(
        "bac.statement",
        &CR,
        "^Estado de cuenta",
        ignore!(
            "bac.statement",
            "account statement; statements are not movements"
        ),
    );
    v
}

/// The currency token of `Monto` (`CRC`/`USD`/`EUR`) is what the bank charged to the card: a purchase made in EUR on a
/// card billed in CRC/USD is booked in whatever the mail's `Monto` prints, never converted or guessed here.
fn currency(s: &str) -> Option<&'static str> {
    match s {
        "CRC" | "Colones" => Some("CRC"),
        "EUR" => Some("EUR"),
        "USD" | "Dolares" | "Dólares" => Some("USD"),
        _ => None,
    }
}

/// Some BAC times print one-digit minutes/seconds (`15:2:39`).
fn pad_time(t: &str) -> String {
    t.split(':')
        .map(|p| format!("{p:0>2}"))
        .collect::<Vec<_>>()
        .join(":")
}

fn purchase(m: &Mail) -> Outcome {
    const T: &str = "bac.purchase";
    static CARD: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\*{4,}(\d{4})").expect("static regex"));
    static MONTO: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^([A-Z]{3}) ([\d.,]+)$").expect("static regex"));
    // "Nov 9, 2025, 18:29", "Nov 27,2025, 00:00", "Ago 7, 26 , 19:01"
    static FECHA: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(\p{L}{3}) (\d{1,2}), ?(\d{2}|\d{4}) ?, ?(\d{1,2}:\d{2})$")
            .expect("static regex")
    });
    let Some(html) = &m.html else {
        return err(T, "no html body");
    };
    let rows = labelled(
        html,
        &[
            "Comercio",
            "Fecha",
            "Tipo de Transacción",
            "Monto",
            "Autorización",
            "Referencia",
        ],
    );
    let Some(tipo) = rows.get("Tipo de Transacción").map(|t| t.to_uppercase()) else {
        return err(T, "missing Tipo de Transacción");
    };
    let Some(merchant) = rows.get("Comercio").filter(|c| !c.is_empty()) else {
        return err(T, "missing Comercio");
    };
    // An unknown type is an error, never assumed to be a purchase.
    let kind = if ["COMPRA", "RETIRO", "CARGO"]
        .iter()
        .any(|p| tipo.starts_with(p))
    {
        Kind::Expense
    } else if ["REVERSO", "ANULACION", "ANULACIÓN"]
        .iter()
        .any(|p| tipo.starts_with(p))
    {
        Kind::Refund
    } else if tipo.starts_with("PAGO") && merchant.to_uppercase().contains("RED PUNTOS") {
        return Outcome::Ignored {
            template: T.into(),
            reason:
                "points redemption; the redemption receipt and the card payment are not a purchase"
                    .into(),
        };
    } else if tipo == "CHECK_IN" {
        return Outcome::Ignored {
            template: T.into(),
            reason: "check-in authorisation hold; no settled movement".into(),
        };
    } else {
        return err(T, "unknown Tipo de Transacción");
    };
    let Some(mc) = rows.get("Monto").and_then(|v| MONTO.captures(v)) else {
        return err(T, "unreadable Monto");
    };
    let amt = lead_zero(&mc[2]);
    let Some(amount) = parse_money(&amt, Format::Us) else {
        return err(T, "Monto not in US format");
    };
    if amount.is_zero() {
        return Outcome::Ignored {
            template: T.into(),
            reason: "zero-amount authorisation".into(),
        };
    }
    let Some(fc) = rows.get("Fecha").and_then(|v| FECHA.captures(v)) else {
        return err(T, "unreadable Fecha");
    };
    let Some(month) = MONTHS.iter().position(|x| x.eq_ignore_ascii_case(&fc[1])) else {
        return err(T, "unknown month");
    };
    let year = if fc[3].len() == 2 {
        format!("20{}", &fc[3])
    } else {
        fc[3].to_owned()
    };
    let Some(occurred_at) = local_dt(&format!("{}/{}/{year}", &fc[2], month + 1), &fc[4]) else {
        return err(T, "invalid Fecha");
    };
    let Some(cur) = currency(&mc[1]) else {
        return err(T, "unknown currency");
    };
    let Some(card) = CARD.captures(html) else {
        return err(T, "no masked card");
    };
    // The network is printed right before the masked number ("AMEX ***********4239").
    static BRAND: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?:^|\s)([A-ZÁÉÍÓÚ][A-ZÁÉÍÓÚ ]{2,24}?)\s*:?\s*\*{4,}\d{4}")
            .expect("static regex")
    });
    let instrument = BRAND.captures(&ws(&m.text)).map(|b| b[1].trim().to_owned());
    // namespaced so an authorisation code can never equal a reference number
    let key = [("Autorización", "auth"), ("Referencia", "ref")]
        .iter()
        .find_map(|(l, ns)| {
            rows.get(l)
                .filter(|v| !v.is_empty())
                .map(|v| format!("{ns}:{v}"))
        });
    Outcome::Txn(ParsedTxn {
        template: T.into(),
        kind,
        bank: "BAC".into(),
        hint: Hint::Card(card[1].to_owned()),
        amount,
        currency: cur,
        occurred_at,
        merchant: merchant.to_owned(),
        payer: None,
        txn_key: key,
        instrument,
    })
}

fn sinpe(m: &Mail) -> Outcome {
    static RE: LazyLock<[Regex; 6]> = LazyLock::new(|| {
        [
            // anchored on the debit-order sentence: a payer's free-text concept can say anything
            Regex::new(r"con orden de débito a la cuenta IBAN .{0,200}?fue rechazada por el siguiente motivo").expect("static regex"),
            Regex::new(r"recibió una transferencia SINPE|se acreditó en la cuenta IBAN").expect("static regex"),
            Regex::new(r"(?i)un monto de ([\d.,]*\d) (Colones|Dolares|Dólares)").expect("static regex"),
            Regex::new(r"cuenta IBAN CR[\dX]*?(\d{4})\b").expect("static regex"),
            // outgoing "Día y hora: 10/11/2025 03:51:05 p.m." / incoming "el día 17/11/2025 a las 11:24 AM"
            Regex::new(r"(?i)(?:Día y hora:?|el día|el) (\d{1,2}/\d{1,2}/\d{4}) (?:a las )?(\d{1,2}:\d{2}(?::\d{2})? ?[ap]\.?m\.?)")
                .expect("static regex"),
            Regex::new(r"número de referencia (\d+)").expect("static regex"),
        ]
    });
    static CONCEPT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"por concepto (?:de )?(.+?)(?:,? la cual|\. Muchas|\.Día y hora)")
            .expect("static regex")
    });
    let t = ws(&m.text);
    // Same sender and subject as a successful one, with an amount: checked first.
    // only before "por concepto": the payer's concept can't trigger it
    let head = t.split("por concepto").next().unwrap_or(&t);
    if RE[0].is_match(head) {
        return Outcome::Ignored {
            template: "bac.sinpe.rejected".into(),
            reason: "SINPE transfer rejected; no money moved".into(),
        };
    }
    let incoming = RE[1].is_match(&t);
    let id = if incoming {
        "bac.sinpe.in"
    } else {
        "bac.sinpe.out"
    };
    if !incoming && !t.contains("debitando su cuenta") {
        return err(id, "unknown SINPE shape");
    }
    let (Some(a), Some(i), Some(d)) = (RE[2].captures(&t), RE[3].captures(&t), RE[4].captures(&t))
    else {
        return err(id, "missing amount, account or date");
    };
    let (Some(amount), Some(cur)) = (parse_money(&a[1], Format::Us), currency(&a[2])) else {
        return err(id, "amount not in US format");
    };
    let Some(occurred_at) = local_dt(&d[1], &d[2]) else {
        return err(id, "invalid date");
    };
    let concept = CONCEPT.captures(&t).map(|c| c[1].to_owned());
    Outcome::Txn(ParsedTxn {
        template: id.into(),
        kind: if incoming {
            Kind::Income
        } else {
            Kind::Expense
        },
        bank: "BAC".into(),
        hint: Hint::Account(i[1].to_owned()),
        amount,
        currency: cur,
        occurred_at,
        merchant: concept.unwrap_or_else(|| {
            if incoming {
                "Transferencia SINPE recibida"
            } else {
                "Transferencia SINPE"
            }
            .into()
        }),
        payer: None,
        txn_key: RE[5].captures(&t).map(|c| c[1].to_owned()),
        instrument: None,
    })
}

/// Local transfer, currency printed as a suffix (`83,189.44 CRC`).
fn transfer_in(m: &Mail) -> Outcome {
    const T: &str = "bac.transfer.in";
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"comunica que (.+?) realizó una transferencia(?: electrónica)? a su cuenta N° \**(\d{4})\. La transferencia se realizó el día (\d{2}-\d{2}-\d{4}) a las ([\d:]+) horas; por un monto de ([\d.,]+) ([A-Z]{3}) ?, por concepto de: "?(.*?)"? El número de referencia es (\d+)"#,
        )
        .expect("static regex")
    });
    let t = ws(&m.text);
    let Some(c) = RE.captures(&t) else {
        return err(T, "transfer sentence not found");
    };
    let (Some(amount), Some(occurred_at)) = (
        parse_money(&c[5], Format::Us),
        local_dt(&c[3], &pad_time(&c[4])),
    ) else {
        return err(T, "amount or date unreadable");
    };
    let Some(cur) = currency(&c[6]) else {
        return err(T, "unknown currency");
    };
    Outcome::Txn(ParsedTxn {
        template: T.into(),
        kind: Kind::Income,
        bank: "BAC".into(),
        hint: Hint::Account(c[2].to_owned()),
        amount,
        currency: cur,
        occurred_at,
        // concept when given, else the payer: 11c needs a name to learn rules and spot own-account moves
        merchant: Some(c[7].trim())
            .filter(|s| !s.is_empty())
            .unwrap_or(c[1].trim())
            .to_owned(),
        payer: Some(c[1].trim().to_owned()),
        txn_key: Some(c[8].to_owned()),
        instrument: None,
    })
}

fn transfer_out(m: &Mail) -> Outcome {
    const T: &str = "bac.transfer.out";
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"transferencia de su cuenta en [A-Z]{3}, número CR\**(\d{4}), por un monto de ([\d.,]+) ([A-Z]{3})\..*? Fecha (\d{1,2}/\d{1,2}/\d{4}) a las ([\d:]+) Número de referencia (\d+)",
        )
        .expect("static regex")
    });
    let t = ws(&m.text);
    let Some(c) = RE.captures(&t) else {
        return err(T, "transfer sentence not found");
    };
    let (Some(amount), Some(occurred_at)) = (
        parse_money(&c[2], Format::Us),
        local_dt(&c[4], &pad_time(&c[5])),
    ) else {
        return err(T, "amount or date unreadable");
    };
    let Some(cur) = currency(&c[3]) else {
        return err(T, "unknown currency");
    };
    Outcome::Txn(ParsedTxn {
        template: T.into(),
        kind: Kind::Expense,
        bank: "BAC".into(),
        hint: Hint::Account(c[1].to_owned()),
        amount,
        currency: cur,
        occurred_at,
        merchant: "Transferencia enviada".into(),
        payer: None,
        txn_key: Some(c[6].to_owned()),
        instrument: None,
    })
}
