//! HTML email bodies: one base layout, per-kind content. Email-only wrapper around the same
//! text/url every channel gets, so the M6b rule (no amounts beyond `EntryCreated`) still holds.
//! Table layout, inline CSS, no remote images (the logo is an inline CID part), no scripts.
use super::{Kind, Outgoing};

pub const LOGO_CID: &str = "logo";

const FONT: &str = "-apple-system,'Segoe UI',Helvetica,Arial,sans-serif";

const HEAD_CSS: &str = "\
:root{color-scheme:light dark}\
@media (prefers-color-scheme:dark){\
.bg{background:#14110c!important}.card{background:#1f1b14!important;border-color:#352f23!important}\
.tx{color:#f1ece2!important}.mu{color:#a89f8d!important}.hr{border-color:#352f23!important}\
.alert{background:#2b2417!important;border-color:#5a4720!important}.warn{background:#33201a!important;border-color:#6b3a2c!important}\
a.lnk{color:#e0a73a!important}}\
@media (max-width:620px){.wrap{width:100%!important}.pad{padding:24px 20px!important}.big{font-size:28px!important}}";

pub fn esc(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&#39;"),
            c => o.push(c),
        }
    }
    o
}

#[derive(Default)]
struct Card {
    /// Small uppercase line above the title.
    kicker: Option<String>,
    /// Large line (the amount of a transaction alert).
    big: Option<String>,
    title: String,
    lines: Vec<(&'static str, String)>,
    /// Boxed "if it wasn't you" block of the security notices.
    notice: Option<(&'static str, &'static str)>,
    button: Option<&'static str>,
    danger: bool,
}

/// `(es, en)` picked by language.
fn t<'a>(es: bool, a: &'a str, b: &'a str) -> &'a str {
    if es { a } else { b }
}

fn security(es: bool, title: String) -> Card {
    Card {
        kicker: Some(t(es, "Aviso de seguridad", "Security notice").into()),
        title,
        notice: Some(if es {
            (
                "Si no fuiste tú…",
                "Cambia tu contraseña de inmediato, revisa tus sesiones activas y avisa a quien administre esta instancia. Si fuiste tú, no necesitas hacer nada.",
            )
        } else {
            (
                "If this wasn't you…",
                "Change your password right away, review your active sessions and tell whoever runs this instance. If it was you, you don't need to do anything.",
            )
        }),
        button: Some(t(es, "Revisar mi cuenta", "Review my account")),
        danger: true,
        ..Card::default()
    }
}

/// `EntryCreated` text is "<amount> · <description> · <accounts>" (see `entry.rs`); anything
/// else (an import summary, a short text) shows as a plain title.
fn entry_card(es: bool, text: &str) -> Card {
    let parts: Vec<&str> = text.split(" \u{b7} ").collect();
    let button = Some(t(es, "Ver movimiento", "View transaction"));
    match parts[..] {
        [amount, merchant, account] => Card {
            kicker: Some(
                if amount.starts_with('+') {
                    t(es, "Nuevo ingreso registrado", "New income recorded")
                } else {
                    t(es, "Nuevo gasto registrado", "New expense recorded")
                }
                .into(),
            ),
            big: Some(amount.into()),
            title: merchant.into(),
            lines: vec![(t(es, "Cuenta", "Account"), account.into())],
            button,
            ..Card::default()
        },
        _ => Card {
            kicker: Some(t(es, "Nuevo movimiento", "New transaction").into()),
            title: text.into(),
            button,
            ..Card::default()
        },
    }
}

fn card(kind: Kind, es: bool, text: &str) -> Card {
    let plain = |kicker: &str, button: &'static str| Card {
        kicker: Some(kicker.into()),
        title: text.into(),
        button: Some(button),
        ..Card::default()
    };
    match kind {
        Kind::EntryCreated => entry_card(es, text),
        Kind::ReportReady => plain(
            t(es, "Informe mensual", "Monthly report"),
            t(es, "Ver informe", "View report"),
        ),
        Kind::Budget80 => plain(
            t(es, "Presupuesto", "Budget"),
            t(es, "Ver presupuesto", "View budget"),
        ),
        Kind::Budget100 => Card {
            danger: true,
            ..plain(
                t(es, "Presupuesto", "Budget"),
                t(es, "Ver presupuesto", "View budget"),
            )
        },
        Kind::AccountBelowLimit => plain(
            t(es, "Cuenta", "Account"),
            t(es, "Ver cuenta", "View account"),
        ),
        Kind::Reminder => plain(
            t(es, "Recordatorio", "Reminder"),
            t(es, "Ver gastos", "View expenses"),
        ),
        Kind::RecurringCreated => plain(
            t(es, "Movimiento recurrente", "Recurring transaction"),
            t(es, "Ver movimientos", "View transactions"),
        ),
        Kind::FxFailing => plain(
            t(es, "Administración", "Administration"),
            t(es, "Abrir ajustes", "Open settings"),
        ),
        Kind::PasswordReset | Kind::EmailChanged | Kind::TotpDisabled => security(es, text.into()),
        Kind::AccountsReceived | Kind::AccountsMoved => plain(
            t(es, "Cuentas", "Accounts"),
            t(es, "Ver cuentas", "View accounts"),
        ),
        Kind::JobPaused | Kind::MailPaused | Kind::Test => {
            plain("", t(es, "Abrir CoinCraft", "Open CoinCraft"))
        }
    }
}

/// `https://host/path` -> `host`.
fn host(public_url: &str) -> &str {
    let s = public_url.split_once("://").map_or(public_url, |(_, r)| r);
    s.split(['/', '?', '#']).next().unwrap_or(s)
}

fn button(label: &str, url: &str, danger: bool) -> String {
    let bg = if danger { "#b3261e" } else { "#a86f00" };
    format!(
        "<table role=\"presentation\" cellpadding=\"0\" cellspacing=\"0\" border=\"0\" style=\"margin:24px 0 4px\"><tr>\
<td bgcolor=\"{bg}\" style=\"border-radius:8px;background:{bg}\"><a href=\"{}\" style=\"display:inline-block;padding:13px 26px;\
font:600 16px/20px {FONT};color:#ffffff;text-decoration:none;border-radius:8px;border:1px solid {bg}\">{}</a></td></tr></table>",
        esc(url),
        esc(label)
    )
}

/// The full HTML document for `out`. `public_url` only feeds the footer.
pub fn html(out: &Outgoing, public_url: Option<&str>) -> String {
    let es = out.lang == "es";
    let c = card(out.kind, es, &out.text);
    let mut body = String::new();
    if let Some(k) = c.kicker.as_deref().filter(|k| !k.is_empty()) {
        if c.danger && c.notice.is_some() {
            body += &format!(
                "<div class=\"warn\" style=\"background:#fdecea;border:1px solid #f1b8b3;border-radius:8px;padding:10px 14px;margin:0 0 16px;font-size:14px\"><span style=\"color:#8c1d18\">{}</span></div>",
                esc(k)
            );
        } else {
            body += &format!(
                "<p class=\"mu\" style=\"margin:0 0 4px;font-size:13px;color:#7a705c;text-transform:uppercase;letter-spacing:.6px\">{}</p>",
                esc(k)
            );
        }
    }
    if let Some(b) = &c.big {
        body += &format!(
            "<p class=\"tx big\" style=\"margin:0 0 4px;font:700 34px/40px {FONT};color:#2a2418\">{}</p>",
            esc(b)
        );
    }
    let (size, w) = if c.big.is_some() {
        (17, 400)
    } else {
        (22, 700)
    };
    body += &format!(
        "<p class=\"tx\" style=\"margin:0 0 16px;font:{w} {size}px/28px {FONT};color:#2a2418\">{}</p>",
        esc(&c.title)
    );
    if !c.lines.is_empty() {
        let rows: Vec<String> = c
            .lines
            .iter()
            .map(|(l, v)| {
                format!(
                    "{}: <span class=\"tx\" style=\"color:#2a2418\">{}</span>",
                    esc(l),
                    esc(v)
                )
            })
            .collect();
        body += &format!(
            "<table role=\"presentation\" width=\"100%\" cellpadding=\"0\" cellspacing=\"0\" border=\"0\" class=\"hr\" style=\"border-top:1px solid #e6e0d2\"><tr>\
<td class=\"mu\" style=\"padding:12px 0 0;font-size:14px;line-height:22px;color:#7a705c\">{}</td></tr></table>",
            rows.join("<br>")
        );
    }
    if let Some((h, p)) = c.notice {
        body += &format!(
            "<div class=\"alert\" style=\"background:#f7f4ec;border:1px solid #e6e0d2;border-radius:8px;padding:14px 16px;margin-top:16px\">\
<p class=\"tx\" style=\"margin:0 0 6px;font-weight:700\">{}</p><p class=\"tx\" style=\"margin:0;font-size:15px;line-height:22px\">{}</p></div>",
            esc(h),
            esc(p)
        );
    }
    if let (Some(label), Some(url)) = (c.button, &out.url) {
        body += &button(label, url, c.danger);
    }
    let footer = match public_url {
        Some(u) => format!(
            "{} · <a class=\"lnk\" href=\"{}/settings?tab=notifications\" style=\"color:#8a5f0a\">{}</a><br>{}",
            t(
                es,
                "Recibes este correo porque activaste avisos por correo en CoinCraft",
                "You get this email because you turned on email alerts in CoinCraft"
            ),
            esc(u),
            t(es, "Cambiar preferencias", "Change preferences"),
            esc(host(u))
        ),
        None => t(
            es,
            "Recibes este correo porque activaste avisos por correo en CoinCraft",
            "You get this email because you turned on email alerts in CoinCraft",
        )
        .into(),
    };
    format!(
        "<!doctype html>\n<html lang=\"{lang}\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<meta name=\"color-scheme\" content=\"light dark\"><meta name=\"supported-color-schemes\" content=\"light dark\">\
<title>{title}</title><style>{HEAD_CSS}</style></head>\n\
<body class=\"bg\" style=\"margin:0;padding:0;background:#f4f1ea\">\
<div style=\"display:none;max-height:0;overflow:hidden;opacity:0\">{title}</div>\
<table role=\"presentation\" width=\"100%\" cellpadding=\"0\" cellspacing=\"0\" border=\"0\" class=\"bg\" bgcolor=\"#f4f1ea\" style=\"background:#f4f1ea\"><tr><td align=\"center\" style=\"padding:24px 12px\">\
<table role=\"presentation\" class=\"wrap\" width=\"600\" cellpadding=\"0\" cellspacing=\"0\" border=\"0\" style=\"width:600px;max-width:600px\">\
<tr><td style=\"padding:0 4px 16px\"><table role=\"presentation\" cellpadding=\"0\" cellspacing=\"0\" border=\"0\"><tr>\
<td valign=\"middle\"><img src=\"cid:{LOGO_CID}\" width=\"40\" height=\"40\" alt=\"CoinCraft\" style=\"display:block;border:0;width:40px;height:40px\"></td>\
<td valign=\"middle\" class=\"tx\" style=\"padding-left:10px;font:700 20px/24px {FONT};color:#2a2418;letter-spacing:.2px\">CoinCraft</td></tr></table></td></tr>\
<tr><td class=\"card pad\" bgcolor=\"#ffffff\" style=\"background:#ffffff;border:1px solid #e6e0d2;border-radius:12px;padding:32px;font:400 16px/24px {FONT};color:#2a2418\">{body}</td></tr>\
<tr><td class=\"mu\" style=\"padding:20px 8px 0;font:400 12px/18px {FONT};color:#7a705c;text-align:center\">{footer}</td></tr>\
</table></td></tr></table></body></html>",
        lang = if es { "es" } else { "en" },
        title = esc(&out.text),
    )
}
