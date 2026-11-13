//! DAVIbank templates. During the merger the same templates arrive from `davibank.cr` and `scotiabank.com`
//! (only the brand word differs), so every row is registered for both. Routing is domain + subject; the body decides
//! the shape. Rejected, failed and returned operations carry amounts but are `Ignored`, and a row that is not a
//! movement is an explicit subject stem, never a catch-all.
use super::common::{err, ws};
use super::{Format, parse_money};
use super::{Hint, Kind, Mail, Outcome, ParsedTxn, Template, local_dt};
use regex::Regex;
use std::sync::LazyLock;

const DOMS: [&str; 2] = ["davibank.cr", "scotiabank.com"];
const BANK: &str = "DAVIbank";

/// Marketing and survey mails: explicit stems seen in the corpus (case-insensitive prefixes), so an unseen
/// subject lands in `Unparsed`.
const ADVISORY: &str = r"^\P{L}*(?i:OFERTA ESPECIAL|OFERTA CIERRE DE MES|Oferta-|DESCUBRA ESTA OFERTA|Davibank descubra esta oferta|DAVIbank tiene una oferta|Promocion DAVIbank|(?:FINANCIAMIENTO|CREDITO) PERSONAL DAVIBANK|FINANCIAMIENTO DAVIBANK DISPONIBLE|Financiamiento disponible|Financie sus sueños|Oportunidad de financiamiento|Opciones (?:de financiamiento|pre aprobadas)|Consulte (?:las opciones|el disponible)|Aproveche (?:sus opciones|su financiamiento)|Tenés una opción de financiamiento|INTRA O EXTRAFINANCIAMIENTO|MEJORA DE TASAS|Mejora de condiciones|Refinanciamiento y Préstamo|Solicite (?:su nueva tarjeta|hoy mismo su Préstamo)|Solicita tu préstamo|Tarjeta preaprobada|TARJETA VISA CASH BACK|Credito Aprobado Davibank|Traslade su credito|Una opción de crédito|Tu Próximo vehículo|Viaje protegido|Seguro de Viaje|Ya tiene todo listo para su próximo|Te gustaría recibir dinero de vuelta|Su dinero puede trabajar|Sus proyectos este|Desidete hacerlo|Decidete hacerlo|DAVIban va de la mano|DAVIbank apoya su|Beneficios DAVIbank|BENEFICIO SCOTIABANK|Nuevo beneficio: Aumento de categoría|Pregunte por sus opciones|Ordene sus finanzas|Corré la voz|Conoce a alguien|Asunto: Consulte sus ofertas|Expoconstruccion)";

pub fn templates() -> Vec<Template> {
    let mut v = Vec::new();
    let mut add = |id, subject: &str, parse: fn(&Mail) -> Outcome| {
        for domain in DOMS {
            v.push(Template {
                id,
                domain,
                subject: Regex::new(subject).expect("static regex"),
                parse,
            });
        }
    };
    // first match wins: a failed or rejected notice must not reach a success parser
    add(
        "davibank.rejected",
        "^(?:Rechazo de débito en tiempo real|Transferencia fallida|Devolución de débito directo)",
        rejected,
    );
    add(
        "davibank.sinpe",
        "^Envío exitoso de (?:débito en tiempo real|pago inmediato)",
        sinpe,
    );
    add(
        "davibank.mirror",
        "^(?:Recepción de débito en tiempo real|Notificación de transferencia SINPE) *$",
        ignore!(
            "davibank.mirror",
            "debit or transfer notice with no account or time; the account alert and the SINPE notice carry the movement"
        ),
    );
    add(
        "davibank.purchase",
        "^Alerta Transacción Tarjeta de Crédito (?:Titular|Adicional)",
        purchase,
    );
    add(
        "davibank.card_payment",
        "^Alerta Confirmación Pago Tarjeta de Crédito",
        card_payment,
    );
    add(
        "davibank.account",
        "^Alertas (?:DAVIbank|Scotiabank) Costa Rica",
        account,
    );
    add("davibank.service", "^Pago de [Ss]ervicios$", service);
    add(
        "davibank.security",
        "^(?:Inicio de sesión en canales digitales|Notificación de inicio de sesión en Banca|Notificación de Token|Notificación de Inclusión de nuevo favorito|Su tarjeta ha sido (?:activada|desactivada) en la billetera)",
        ignore!(
            "davibank.security",
            "login, token, favourite-account or wallet notice; no money movement"
        ),
    );
    add(
        "davibank.statement",
        "^(?:Estado de cuenta de su tarjeta|Estimado cliente, adjunto encontrara su estado de cuenta)",
        ignore!(
            "davibank.statement",
            "account statement; statements are not movements"
        ),
    );
    add(
        "davibank.servicing",
        r"^(?:(?:Informe de su trámite|Notificación de desembolso) *$|SEGUIMIENTO DE CASO|RE: \[External\] Re: SEGUIMIENTO DE CASO|Recordatorio : Valoramos su opinión)",
        ignore!(
            "davibank.servicing",
            "service case, survey or financing notice; the credit itself arrives as an account alert"
        ),
    );
    add(
        "davibank.advisory",
        ADVISORY,
        ignore!("davibank.advisory", "marketing offer; no money movement"),
    );
    v
}

fn rejected(_: &Mail) -> Outcome {
    Outcome::Ignored {
        template: "davibank.rejected".into(),
        reason: "failed, rejected or returned operation; no money moved".into(),
    }
}

fn currency(s: &str) -> Option<&'static str> {
    match s {
        "CRC" => Some("CRC"),
        "USD" => Some("USD"),
        _ => None,
    }
}

/// Amounts print as `1,234.56` or `1234.56`, always US.
const AMOUNT: &str = r"\d[\d,]*(?:\.\d+)?";

#[allow(clippy::too_many_arguments)]
fn txn(
    template: &'static str,
    kind: Kind,
    hint: Hint,
    amount: &str,
    cur: &str,
    occurred_at: Option<chrono::DateTime<chrono::Utc>>,
    merchant: &str,
    txn_key: Option<String>,
) -> Outcome {
    let Some(amount) = parse_money(amount, Format::Us) else {
        return err(template, "amount not in US format");
    };
    let Some(currency) = currency(cur) else {
        return err(template, "unknown currency");
    };
    if amount.is_zero() {
        return Outcome::Ignored {
            template: template.into(),
            reason: "zero-amount authorisation".into(),
        };
    }
    let Some(occurred_at) = occurred_at else {
        return err(template, "no readable date");
    };
    Outcome::Txn(ParsedTxn {
        template: template.into(),
        kind,
        bank: BANK.into(),
        hint,
        amount,
        currency,
        occurred_at,
        merchant: merchant.to_owned(),
        payer: None,
        txn_key,
        instrument: None,
    })
}

/// SINPE sent or received; the direction is the body's wording, and both legs of an own-account transfer print the
/// same reference.
fn sinpe(m: &Mail) -> Outcome {
    static PAYER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"le comunica que (.+?) envió una transacción SINPE a su cuenta")
            .expect("static regex")
    });
    static RE: LazyLock<[Regex; 5]> = LazyLock::new(|| {
        [
            Regex::new(&format!(r"monto de ({AMOUNT}) ([A-Z]{{3}})")).expect("static regex"),
            Regex::new(r"(\d{4})/(\d{2})/(\d{2}) (\d{1,2}:\d{2}:\d{2} [AP]M)")
                .expect("static regex"),
            Regex::new(r"referencia(?: es:)? #?(\d+)").expect("static regex"),
            Regex::new(r"cuenta (?:cliente N° )?CR[\dXx]*?(\d{4})\b").expect("static regex"),
            Regex::new(r"por concepto de (.+?)(?: \.)?(?: Para (?:más|mayor) información|$)")
                .expect("static regex"),
        ]
    });
    let t = ws(&m.text);
    // the bank's own sentence ends where the payer's free-text concept starts: only it decides direction and
    // rejection
    let head = t
        .split_once("por concepto de")
        .map_or(t.as_str(), |(h, _)| h);
    let incoming = head.contains("envió una transacción SINPE a su cuenta");
    if incoming && head.contains("usted realizó una transacción SINPE") {
        return err("davibank.sinpe", "both SINPE direction sentences");
    }
    let (id, kind, fallback) = if incoming {
        (
            "davibank.sinpe.in",
            Kind::Income,
            "Transferencia SINPE recibida",
        )
    } else {
        ("davibank.sinpe.out", Kind::Expense, "Transferencia SINPE")
    };
    if [
        "no fue procesada",
        "fue denegada",
        "fue rechazada",
        "NO FUE PROCES",
    ]
    .iter()
    .any(|w| head.contains(w))
    {
        return rejected(m);
    }
    if !incoming && !head.contains("usted realizó una transacción SINPE") {
        return err(id, "unknown SINPE shape");
    }
    let (Some(a), Some(d), Some(r), Some(acc)) = (
        RE[0].captures(&t),
        RE[1].captures(&t),
        RE[2].captures(&t),
        RE[3].captures(&t),
    ) else {
        return err(id, "missing amount, date, reference or account");
    };
    let payer = incoming
        .then(|| {
            PAYER
                .captures(&t)
                .and_then(|c| c.get(1).map(|c| c.as_str().trim().to_owned()))
        })
        .flatten();
    match txn(
        id,
        kind,
        Hint::Account(acc[1].to_owned()),
        &a[1],
        &a[2],
        local_dt(&format!("{}/{}/{}", &d[3], &d[2], &d[1]), &d[4]),
        RE[4]
            .captures(&t)
            .map_or(fallback, |c| c.get(1).map_or(fallback, |c| c.as_str())),
        Some(r[1].to_owned()),
    ) {
        Outcome::Txn(mut parsed) => {
            parsed.payer = payer;
            Outcome::Txn(parsed)
        }
        outcome => outcome,
    }
}

fn purchase(m: &Mail) -> Outcome {
    const T: &str = "davibank.purchase";
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(r"transacción realizada en (.+?), el día (\d{{2}}/\d{{2}}/\d{{4}}) a las (\d{{1,2}}:\d{{2}} [AP]M) con su tarjeta de crédito .+? terminada en (\d{{4}}) con número de autorización \d+ y referencia (\d+) por ([A-Z]{{3}}) ({AMOUNT}),? fue aprobada"))
            .expect("static regex")
    });
    let t = ws(&m.text);
    if ["fue rechazada", "fue denegada"]
        .iter()
        .any(|w| t.contains(w))
    {
        return rejected(m);
    }
    let Some(c) = RE.captures(&t) else {
        return err(T, "purchase sentence not found");
    };
    let out = txn(
        T,
        Kind::Expense,
        Hint::Card(c[4].to_owned()),
        &c[7],
        &c[6],
        local_dt(&c[2], &c[3]),
        &c[1],
        Some(format!("ref:{}", &c[5])),
    );
    // "tarjeta de crédito titular VISA terminada en": the type and network as the mail words them
    static PRODUCT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"tarjeta de (crédito|débito) (?:titular )?(.{1,30}?) terminada en")
            .expect("static regex")
    });
    match out {
        Outcome::Txn(p) => Outcome::Txn(ParsedTxn {
            instrument: PRODUCT.captures(&t).map(|p| format!("{} {}", &p[1], &p[2])),
            ..p
        }),
        o => o,
    }
}

/// Names the card that was paid and no source account; the body date has no time, so the Date header stands in.
fn card_payment(m: &Mail) -> Outcome {
    const T: &str = "davibank.card_payment";
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(r"se recibió el pago a su tarjeta de crédito ?, terminada en (\d{{4}}), por ([A-Z]{{3}}) ({AMOUNT}), el día"))
            .expect("static regex")
    });
    let t = ws(&m.text);
    let Some(c) = RE.captures(&t) else {
        return err(T, "payment sentence not found");
    };
    txn(
        T,
        Kind::CardPayment,
        Hint::Card(c[1].to_owned()),
        &c[3],
        &c[2],
        m.sent,
        "Pago de tarjeta de crédito",
        None,
    )
}

/// Any credit or debit on a bank account, whatever caused it; it names no counterpart and no reference, and the
/// same movement can also be notified by a SINPE or card-payment mail.
fn account(m: &Mail) -> Outcome {
    const T: &str = "davibank.account";
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(r"realizó un (crédito|débito) a la cuenta bancaria en [A-Z]{{3}} terminada en \*+(\d{{4}}) ?, por un monto de ([A-Z]{{3}}) ({AMOUNT}) ?\. ?La transacción se realizó el día (\d{{2}})-(\d{{2}})-(\d{{4}}) (\d{{2}}:\d{{2}}:\d{{2}})"))
            .expect("static regex")
    });
    let t = ws(&m.text);
    let Some(c) = RE.captures(&t) else {
        return err(T, "account alert sentence not found");
    };
    let (id, kind, merchant) = if &c[1] == "crédito" {
        ("davibank.account.credit", Kind::Income, "Crédito en cuenta")
    } else {
        ("davibank.account.debit", Kind::Expense, "Débito en cuenta")
    };
    txn(
        id,
        kind,
        Hint::Account(c[2].to_owned()),
        &c[4],
        &c[3],
        local_dt(&format!("{}/{}/{}", &c[5], &c[6], &c[7]), &c[8]),
        merchant,
        None,
    )
}

/// Utility payment (labels sometimes arrive glued to their values); the mail names the payee but no account, and no time.
fn service(m: &Mail) -> Outcome {
    const T: &str = "davibank.service";
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(r"ha realizado un pago de servicios con las siguientes características: (.+?) ?Nombre.*?Monto ?¢ ?({AMOUNT})"))
            .expect("static regex")
    });
    let t = ws(&m.text);
    let Some(c) = RE.captures(&t) else {
        return err(T, "service payment sentence not found");
    };
    txn(
        T,
        Kind::Expense,
        Hint::None,
        &c[2],
        "CRC",
        m.sent,
        &c[1],
        None,
    )
}
