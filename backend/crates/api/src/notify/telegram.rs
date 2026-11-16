//! Telegram Bot API transport. The bot token sits in the request URL, so a `reqwest::Error`
//! (its Display and Debug print the URL) is never formatted, logged or returned: every failure
//! is mapped to a fixed code.
use super::{Kind, Outgoing, SendError, templates};
use crate::AppState;
use serde_json::{Value, json};
use std::time::Duration;

const MAX_MESSAGE: usize = 4096;
const MAX_BODY: usize = 1 << 20;

/// Telegram's HTML body, rebuilt from the plain `render()` text so the other channels stay as they
/// are. Every text is escaped; the amount appears only for entry kinds (it is already in their text).
fn visual(out: &Outgoing) -> String {
    let es = out.lang == "es";
    let t = |e: &'static str, n: &'static str| if es { e } else { n };
    let text = out.text.as_str();
    let inner = |p: &str, s: &str| {
        text.strip_prefix(p)
            .and_then(|x| x.strip_suffix(s))
            .unwrap_or(text)
            .to_owned()
    };
    let none = || text.to_owned();
    let mut account = None;
    let (icon, title, detail, label): (&str, String, String, Option<&str>) = match out.kind {
        Kind::EntryCreated => {
            let (icon, title, detail, acc, label) = entry(out, es);
            account = acc;
            (icon, title, detail, label)
        }
        Kind::Reminder => (
            "🔔",
            t("CoinCraft te recuerda", "CoinCraft reminds you").into(),
            inner(t("Recordatorio: ", "Reminder: "), ""),
            Some(t("Abrir movimientos", "Open entries")),
        ),
        Kind::RecurringCreated => (
            "⚪",
            t(
                "CoinCraft registró un movimiento recurrente",
                "CoinCraft recorded a recurring entry",
            )
            .into(),
            none(),
            Some(t("Abrir movimientos", "Open entries")),
        ),
        Kind::AccountBelowLimit => (
            "⚠️",
            t(
                "CoinCraft avisa: cuenta bajo su límite",
                "CoinCraft warns: account below its limit",
            )
            .into(),
            inner(
                t("Cuenta bajo su límite: ", "Account below its limit: "),
                "",
            ),
            Some(t("Abrir cuentas", "Open accounts")),
        ),
        Kind::Budget80 => (
            "⚠️",
            t(
                "CoinCraft avisa: presupuesto al 80 %",
                "CoinCraft warns: budget at 80%",
            )
            .into(),
            format!(
                "{}{}",
                inner(
                    "",
                    t(
                        " llegó al 80 % del presupuesto",
                        " reached 80% of its budget"
                    )
                ),
                t(" se acerca al límite", " is nearing its limit")
            ),
            Some(t("Abrir presupuesto", "Open budget")),
        ),
        Kind::Budget100 => (
            "‼️",
            t(
                "CoinCraft avisa: presupuesto al 100 %",
                "CoinCraft warns: budget at 100%",
            )
            .into(),
            format!(
                "{}{}",
                inner(
                    "",
                    t(
                        " llegó al 100 % del presupuesto",
                        " reached 100% of its budget"
                    )
                ),
                t(" llegó al límite", " reached its limit")
            ),
            Some(t("Abrir presupuesto", "Open budget")),
        ),
        Kind::JobPaused => (
            "⏸️",
            format!(
                "{} {}",
                t("CoinCraft avisa:", "CoinCraft warns:"),
                inner(
                    "",
                    t(
                        " en pausa: credencial rechazada",
                        " paused: credential rejected"
                    )
                ) + t(" en pausa", " paused")
            ),
            t("Credencial rechazada", "Credential rejected").into(),
            Some(t("Abrir", "Open")),
        ),
        Kind::ReportReady => (
            "📊",
            t("CoinCraft: informe listo", "CoinCraft: report ready").into(),
            if es {
                inner("Tu informe de ", " está listo")
            } else {
                inner("Your ", " report is ready")
            },
            Some(t("Abrir informe", "Open report")),
        ),
        Kind::FxFailing => (
            "🟡",
            t(
                "CoinCraft avisa: sin tipo de cambio",
                "CoinCraft warns: no exchange rate",
            )
            .into(),
            t(
                "No se pudo obtener el de hoy",
                "Today's rate could not be fetched",
            )
            .into(),
            Some(t("Abrir administración", "Open administration")),
        ),
        Kind::MailPaused => (
            "⏸️",
            t(
                "CoinCraft avisa: lectura de correo en pausa",
                "CoinCraft warns: mail reading paused",
            )
            .into(),
            "–".into(),
            Some(t("Abrir importación bancaria", "Open bank import")),
        ),
        Kind::PasswordReset | Kind::EmailChanged | Kind::TotpDisabled => (
            "🟣",
            t("CoinCraft avisa: seguridad", "CoinCraft warns: security").into(),
            none(),
            Some(t("Revisar seguridad", "Review security")),
        ),
        Kind::AccountsReceived | Kind::AccountsMoved => (
            "👥",
            t("CoinCraft avisa: cuentas", "CoinCraft warns: accounts").into(),
            none(),
            Some(t("Abrir cuentas", "Open accounts")),
        ),
        Kind::Test => (
            "✅",
            t("CoinCraft confirma: prueba", "CoinCraft confirms: test").into(),
            t("Telegram está conectado", "Telegram is connected").into(),
            None,
        ),
    };
    let link = out
        .url
        .as_deref()
        .zip(label)
        .map(|(u, l)| format!("<a href=\"{}\">{l}</a>", templates::esc(u)));
    let head = format!("<b>{icon} {}</b>", templates::esc(&title));
    let acc = account.map(|a| templates::esc(&a));
    let line = |link: Option<&String>| {
        let parts: Vec<&str> = acc.iter().chain(link).map(String::as_str).collect();
        if parts.is_empty() {
            String::new()
        } else {
            format!("\n{}", parts.join(" · "))
        }
    };
    let mut tail = line(link.as_ref());
    // A huge public URL must not push the alert past the limit: the link goes first.
    if head.chars().count() + tail.chars().count() > MAX_MESSAGE {
        tail = line(None);
    }
    // Telegram caps a message at 4096 chars: trim the detail, one escaped char at a time so no
    // entity is cut, and keep the title and the link.
    let mut budget = MAX_MESSAGE.saturating_sub(head.chars().count() + tail.chars().count() + 1);
    let mut body = head;
    if !detail.is_empty() && budget > 0 {
        body.push('\n');
        for c in detail.chars() {
            let e = templates::esc(c.encode_utf8(&mut [0; 4]));
            if e.chars().count() > budget {
                break;
            }
            budget -= e.chars().count();
            body.push_str(&e);
        }
    }
    body.push_str(&tail);
    body
}

type Parts = (
    &'static str,
    String,
    String,
    Option<String>,
    Option<&'static str>,
);

/// Entry text is "<head> · <desc> · <accounts>" (desc may be missing); a bulk-import summary is
/// "<n> imported · <accounts>". Anything ambiguous or unparsable goes out as raw text: the alert
/// and the names are never dropped.
fn entry(out: &Outgoing, es: bool) -> Parts {
    let t = |e: &'static str, n: &'static str| if es { e } else { n };
    let text = out.text.as_str();
    let raw = || {
        let icon = if out.page == Some("incomes") {
            "🟢"
        } else {
            "🔴"
        };
        let label = match out.page {
            Some("review") => Some(t("Revisar importación", "Review import")),
            Some(_) => Some(t("Abrir movimiento", "Open entry")),
            None => None,
        };
        (icon, "CoinCraft".into(), text.into(), None, label)
    };
    let parts: Vec<&str> = text.split(" · ").collect();
    let (head, accounts) = (parts[0], parts[parts.len() - 1]);
    let desc = if parts.len() == 3 { parts[1] } else { "" };
    if parts.len() < 2 || parts.len() > 3 {
        return raw();
    }
    if out.page == Some("review") {
        return if parts.len() == 2 {
            (
                "⚪",
                t(
                    "CoinCraft terminó una importación",
                    "CoinCraft finished an import",
                )
                .into(),
                text.into(),
                None,
                Some(t("Revisar importación", "Review import")),
            )
        } else {
            raw()
        };
    }
    let with = |head: &str, prep: &str| {
        if desc.is_empty() {
            head.to_owned()
        } else {
            format!("{head} {prep} {desc}")
        }
    };
    let acc = Some(format!("{} {accounts}", t("Cuenta", "Account")));
    let (icon, title, detail, acc) = match out.page {
        Some("expenses")
            if let Some(rest) =
                head.strip_prefix(t("Compra a plazos ", "Installment purchase ")) =>
        {
            (
                "🔴",
                t(
                    "CoinCraft registró una compra a plazos",
                    "CoinCraft recorded an installment purchase",
                ),
                with(rest, t("en", "at")),
                acc,
            )
        }
        Some("incomes") if head.starts_with('+') => (
            "🟢",
            t(
                "CoinCraft registró un ingreso",
                "CoinCraft recorded an income",
            ),
            with(head, t("de", "from")),
            acc,
        ),
        Some("expenses") if head.starts_with('\u{2212}') => (
            "🔴",
            t(
                "CoinCraft registró un gasto",
                "CoinCraft recorded an expense",
            ),
            with(head, t("en", "at")),
            acc,
        ),
        Some("expenses") if accounts.contains(" \u{2192} ") => (
            "🔵",
            t(
                "CoinCraft registró una transferencia",
                "CoinCraft recorded a transfer",
            ),
            format!("{head} · {accounts}"),
            None,
        ),
        _ => return raw(),
    };
    (
        icon,
        title.into(),
        detail,
        acc,
        Some(t("Abrir movimiento", "Open entry")),
    )
}

pub struct Detected {
    pub chat_id: String,
    pub first_name: String,
}

fn client() -> Result<reqwest::Client, SendError> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .build()
        .map_err(|_| SendError::Transient("telegram_unavailable"))
}

fn url(st: &AppState, token: &[u8], method: &str) -> Result<String, SendError> {
    let t =
        std::str::from_utf8(token).map_err(|_| SendError::Rejected("telegram_token_rejected"))?;
    Ok(format!("{}/bot{t}/{method}", st.telegram_api))
}

fn by_status(s: u16) -> Result<(), SendError> {
    match s {
        200..=299 => Ok(()),
        401 | 403 => Err(SendError::Rejected("telegram_token_rejected")),
        // 404: Telegram's answer to a malformed token path.
        404 => Err(SendError::Rejected("telegram_token_rejected")),
        400 => Err(SendError::Permanent("telegram_chat_invalid")),
        // getUpdates conflicts with a configured webhook.
        409 => Err(SendError::Permanent("telegram_webhook_set")),
        _ => Err(SendError::Transient("telegram_unavailable")),
    }
}

pub async fn send(
    st: &AppState,
    token: &[u8],
    chat_id: &str,
    out: &Outgoing,
) -> Result<(), SendError> {
    let body = json!({"chat_id": chat_id, "text": visual(out), "parse_mode": "HTML", "disable_web_page_preview": true});
    let res = client()?
        .post(url(st, token, "sendMessage")?)
        .header("content-type", "application/json")
        .body(body.to_string())
        .send()
        .await
        .map_err(|_| SendError::Transient("telegram_unavailable"))?;
    by_status(res.status().as_u16())
}

/// The newest private chat that wrote to the bot, if any.
pub async fn detect(st: &AppState, token: &[u8]) -> Result<Option<Detected>, SendError> {
    let unavailable = SendError::Transient("telegram_unavailable");
    let mut res = client()?
        .get(url(st, token, "getUpdates")?)
        .send()
        .await
        .map_err(|_| unavailable)?;
    by_status(res.status().as_u16())?;
    let mut buf = Vec::new();
    while let Some(c) = res
        .chunk()
        .await
        .map_err(|_| SendError::Transient("telegram_unavailable"))?
    {
        buf.extend_from_slice(&c);
        if buf.len() > MAX_BODY {
            return Err(SendError::Transient("telegram_unavailable"));
        }
    }
    let v: Value =
        serde_json::from_slice(&buf).map_err(|_| SendError::Transient("telegram_unavailable"))?;
    let found = v["result"]
        .as_array()
        .into_iter()
        .flatten()
        .rev()
        .find_map(|u| {
            let chat = &u["message"]["chat"];
            (chat["type"] == "private").then(|| Detected {
                chat_id: chat["id"]
                    .as_i64()
                    .map(|i| i.to_string())
                    .unwrap_or_default(),
                first_name: chat["first_name"].as_str().unwrap_or_default().to_owned(),
            })
        });
    Ok(found.filter(|d| !d.chat_id.is_empty()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notify::message::{self, entry_name, review_name};

    const U: Option<&str> = Some("https://app.example");

    fn v(kind: Kind, name: &str, lang: &str, url: Option<&str>) -> String {
        visual(&message::outgoing(kind, name, lang, url))
    }

    fn a(path: &str, label: &str) -> String {
        format!("<a href=\"https://app.example{path}\">{label}</a>")
    }

    #[test]
    fn every_kind_es_and_en() {
        let id = uuid::Uuid::nil();
        let e = |p: &str| a(&format!("/{p}?entry={id}"), "Abrir movimiento");
        let o = |p: &str| a(&format!("/{p}?entry={id}"), "Open entry");
        let ex = entry_name(false, id, "−₡12 300 · Auto Mercado · BAC");
        let inc = entry_name(true, id, "+₡850 000 · Salario · BAC");
        let tr = entry_name(false, id, "₡50 000 · BAC → Promerica");
        let ins = entry_name(false, id, "Compra a plazos 6 × ₡20 000 · Laptop · BAC");
        let ins_en = entry_name(false, id, "Installment purchase 6 × ₡20 000 · Laptop · BAC");
        let imp = review_name(id, "12 movimientos importados · BAC, Promerica");
        let cases = [
            (
                Kind::EntryCreated,
                ex.as_str(),
                "es",
                format!(
                    "<b>🔴 CoinCraft registró un gasto</b>\n−₡12 300 en Auto Mercado\nCuenta BAC · {}",
                    e("expenses")
                ),
            ),
            (
                Kind::EntryCreated,
                ex.as_str(),
                "en",
                format!(
                    "<b>🔴 CoinCraft recorded an expense</b>\n−₡12 300 at Auto Mercado\nAccount BAC · {}",
                    o("expenses")
                ),
            ),
            (
                Kind::EntryCreated,
                inc.as_str(),
                "es",
                format!(
                    "<b>🟢 CoinCraft registró un ingreso</b>\n+₡850 000 de Salario\nCuenta BAC · {}",
                    e("incomes")
                ),
            ),
            (
                Kind::EntryCreated,
                inc.as_str(),
                "en",
                format!(
                    "<b>🟢 CoinCraft recorded an income</b>\n+₡850 000 from Salario\nAccount BAC · {}",
                    o("incomes")
                ),
            ),
            (
                Kind::EntryCreated,
                tr.as_str(),
                "es",
                format!(
                    "<b>🔵 CoinCraft registró una transferencia</b>\n₡50 000 · BAC → Promerica\n{}",
                    e("expenses")
                ),
            ),
            (
                Kind::EntryCreated,
                tr.as_str(),
                "en",
                format!(
                    "<b>🔵 CoinCraft recorded a transfer</b>\n₡50 000 · BAC → Promerica\n{}",
                    o("expenses")
                ),
            ),
            (
                Kind::EntryCreated,
                ins.as_str(),
                "es",
                format!(
                    "<b>🔴 CoinCraft registró una compra a plazos</b>\n6 × ₡20 000 en Laptop\nCuenta BAC · {}",
                    e("expenses")
                ),
            ),
            (
                Kind::EntryCreated,
                ins_en.as_str(),
                "en",
                "<b>🔴 CoinCraft recorded an installment purchase</b>\n".to_owned()
                    + &format!("6 × ₡20 000 at Laptop\nAccount BAC · {}", o("expenses")),
            ),
            (
                Kind::EntryCreated,
                imp.as_str(),
                "es",
                format!(
                    "<b>⚪ CoinCraft terminó una importación</b>\n12 movimientos importados · BAC, Promerica\n{}",
                    a("/review", "Revisar importación")
                ),
            ),
            (
                Kind::EntryCreated,
                imp.as_str(),
                "en",
                format!(
                    "<b>⚪ CoinCraft finished an import</b>\n12 movimientos importados · BAC, Promerica\n{}",
                    a("/review", "Review import")
                ),
            ),
            (
                Kind::Budget80,
                "Casa",
                "es",
                format!(
                    "<b>⚠️ CoinCraft avisa: presupuesto al 80 %</b>\nCasa se acerca al límite\n{}",
                    a("/budgets", "Abrir presupuesto")
                ),
            ),
            (
                Kind::Budget80,
                "Home",
                "en",
                format!(
                    "<b>⚠️ CoinCraft warns: budget at 80%</b>\nHome is nearing its limit\n{}",
                    a("/budgets", "Open budget")
                ),
            ),
            (
                Kind::Budget100,
                "Casa",
                "es",
                format!(
                    "<b>‼️ CoinCraft avisa: presupuesto al 100 %</b>\nCasa llegó al límite\n{}",
                    a("/budgets", "Abrir presupuesto")
                ),
            ),
            (
                Kind::Budget100,
                "Home",
                "en",
                format!(
                    "<b>‼️ CoinCraft warns: budget at 100%</b>\nHome reached its limit\n{}",
                    a("/budgets", "Open budget")
                ),
            ),
            (
                Kind::Reminder,
                "Comida",
                "es",
                format!(
                    "<b>🔔 CoinCraft te recuerda</b>\nComida\n{}",
                    a("/expenses", "Abrir movimientos")
                ),
            ),
            (
                Kind::Reminder,
                "",
                "en",
                format!(
                    "<b>🔔 CoinCraft reminds you</b>\nNo category\n{}",
                    a("/expenses", "Open entries")
                ),
            ),
            (
                Kind::AccountBelowLimit,
                "BAC",
                "es",
                format!(
                    "<b>⚠️ CoinCraft avisa: cuenta bajo su límite</b>\nBAC\n{}",
                    a("/settings?tab=accounts", "Abrir cuentas")
                ),
            ),
            (
                Kind::AccountBelowLimit,
                "BAC",
                "en",
                format!(
                    "<b>⚠️ CoinCraft warns: account below its limit</b>\nBAC\n{}",
                    a("/settings?tab=accounts", "Open accounts")
                ),
            ),
            (
                Kind::ReportReady,
                "2026-10",
                "es",
                format!(
                    "<b>📊 CoinCraft: informe listo</b>\noctubre\n{}",
                    a("/?month=2026-10", "Abrir informe")
                ),
            ),
            (
                Kind::ReportReady,
                "2026-10",
                "en",
                format!(
                    "<b>📊 CoinCraft: report ready</b>\nOctober\n{}",
                    a("/?month=2026-10", "Open report")
                ),
            ),
            (
                Kind::JobPaused,
                "import",
                "es",
                format!(
                    "<b>⏸️ CoinCraft avisa: Importación en pausa</b>\nCredencial rechazada\n{}",
                    a("/import", "Abrir")
                ),
            ),
            (
                Kind::JobPaused,
                "import",
                "en",
                format!(
                    "<b>⏸️ CoinCraft warns: Import paused</b>\nCredential rejected\n{}",
                    a("/import", "Open")
                ),
            ),
            (
                Kind::MailPaused,
                "",
                "es",
                format!(
                    "<b>⏸️ CoinCraft avisa: lectura de correo en pausa</b>\n–\n{}",
                    a("/settings?tab=bank-import", "Abrir importación bancaria")
                ),
            ),
            (
                Kind::MailPaused,
                "",
                "en",
                format!(
                    "<b>⏸️ CoinCraft warns: mail reading paused</b>\n–\n{}",
                    a("/settings?tab=bank-import", "Open bank import")
                ),
            ),
            (
                Kind::FxFailing,
                "",
                "es",
                format!(
                    "<b>🟡 CoinCraft avisa: sin tipo de cambio</b>\nNo se pudo obtener el de hoy\n{}",
                    a("/settings?tab=admin", "Abrir administración")
                ),
            ),
            (
                Kind::FxFailing,
                "",
                "en",
                format!(
                    "<b>🟡 CoinCraft warns: no exchange rate</b>\nToday&#39;s rate could not be fetched\n{}",
                    a("/settings?tab=admin", "Open administration")
                ),
            ),
            (
                Kind::PasswordReset,
                "",
                "es",
                format!(
                    "<b>🟣 CoinCraft avisa: seguridad</b>\nSe restableció tu contraseña\n{}",
                    a("/settings?tab=security", "Revisar seguridad")
                ),
            ),
            (
                Kind::TotpDisabled,
                "",
                "en",
                format!(
                    "<b>🟣 CoinCraft warns: security</b>\nTwo-step verification was turned off by the server administrator\n{}",
                    a("/settings?tab=security", "Review security")
                ),
            ),
            (
                Kind::EmailChanged,
                "",
                "en",
                format!(
                    "<b>🟣 CoinCraft warns: security</b>\nYour account email was changed\n{}",
                    a("/settings?tab=profile", "Review security")
                ),
            ),
            (
                Kind::AccountsReceived,
                "2",
                "es",
                format!(
                    "<b>👥 CoinCraft avisa: cuentas</b>\nSe te transfirieron 2 cuentas\n{}",
                    a("/settings?tab=accounts", "Abrir cuentas")
                ),
            ),
            (
                Kind::AccountsMoved,
                "1",
                "en",
                format!(
                    "<b>👥 CoinCraft warns: accounts</b>\n1 of your accounts was moved to another person\n{}",
                    a("/settings?tab=accounts", "Open accounts")
                ),
            ),
            (
                Kind::PasswordReset,
                "",
                "en",
                format!(
                    "<b>🟣 CoinCraft warns: security</b>\nYour password was reset\n{}",
                    a("/settings?tab=security", "Review security")
                ),
            ),
            (
                Kind::TotpDisabled,
                "",
                "es",
                format!(
                    "<b>🟣 CoinCraft avisa: seguridad</b>\nLa verificación en dos pasos fue desactivada por el administrador del servidor\n{}",
                    a("/settings?tab=security", "Revisar seguridad")
                ),
            ),
            (
                Kind::EmailChanged,
                "",
                "es",
                format!(
                    "<b>🟣 CoinCraft avisa: seguridad</b>\nSe cambió el correo de tu cuenta\n{}",
                    a("/settings?tab=profile", "Revisar seguridad")
                ),
            ),
            (
                Kind::AccountsReceived,
                "2",
                "en",
                format!(
                    "<b>👥 CoinCraft warns: accounts</b>\n2 accounts were transferred to you\n{}",
                    a("/settings?tab=accounts", "Open accounts")
                ),
            ),
            (
                Kind::AccountsMoved,
                "1",
                "es",
                format!(
                    "<b>👥 CoinCraft avisa: cuentas</b>\n1 de tus cuentas pasó a otra persona\n{}",
                    a("/settings?tab=accounts", "Abrir cuentas")
                ),
            ),
            (
                Kind::RecurringCreated,
                "Streamly",
                "es",
                format!(
                    "<b>⚪ CoinCraft registró un movimiento recurrente</b>\nSe registró Streamly\n{}",
                    a("/expenses", "Abrir movimientos")
                ),
            ),
            (
                Kind::RecurringCreated,
                "Streamly",
                "en",
                format!(
                    "<b>⚪ CoinCraft recorded a recurring entry</b>\nRecorded Streamly\n{}",
                    a("/expenses", "Open entries")
                ),
            ),
            (
                Kind::Reminder,
                "",
                "es",
                format!(
                    "<b>🔔 CoinCraft te recuerda</b>\nSin categoría\n{}",
                    a("/expenses", "Abrir movimientos")
                ),
            ),
            (
                Kind::ReportReady,
                "2026-01",
                "es",
                format!(
                    "<b>📊 CoinCraft: informe listo</b>\nenero\n{}",
                    a("/?month=2026-01", "Abrir informe")
                ),
            ),
            (
                Kind::Test,
                "",
                "es",
                "<b>✅ CoinCraft confirma: prueba</b>\nTelegram está conectado".into(),
            ),
            (
                Kind::Test,
                "",
                "en",
                "<b>✅ CoinCraft confirms: test</b>\nTelegram is connected".into(),
            ),
        ];
        for (kind, name, lang, want) in cases {
            assert_eq!(v(kind, name, lang, U), want, "{kind:?} {lang}");
        }
    }

    #[test]
    fn escapes_omits_link_and_stays_short() {
        // The name is user text: markup in it must arrive as text, the href is escaped too.
        let out = Outgoing {
            text: "Reminder: <b>x</b> & y".into(),
            url: Some("https://app.example/?x=\"&y='".into()),
            kind: Kind::Reminder,
            lang: "en".into(),
            page: None,
        };
        assert_eq!(
            visual(&out),
            "<b>🔔 CoinCraft reminds you</b>\n&lt;b&gt;x&lt;/b&gt; &amp; y\n<a href=\"https://app.example/?x=&quot;&amp;y=&#39;\">Open entries</a>"
        );
        // No public base URL: no link text at all (the account stays on the entry's third line).
        let ex = entry_name(false, uuid::Uuid::nil(), "−₡1 · Café · BAC");
        assert_eq!(
            v(Kind::EntryCreated, &ex, "es", None),
            "<b>🔴 CoinCraft registró un gasto</b>\n−₡1 en Café\nCuenta BAC"
        );
        assert_eq!(
            v(Kind::Budget80, "Casa", "es", None),
            "<b>⚠️ CoinCraft avisa: presupuesto al 80 %</b>\nCasa se acerca al límite"
        );
        // An expense without description, and an unparsable entry: the alert is never dropped.
        let nodesc = entry_name(false, uuid::Uuid::nil(), "−₡1 · BAC");
        assert_eq!(
            v(Kind::EntryCreated, &nodesc, "en", None),
            "<b>🔴 CoinCraft recorded an expense</b>\n−₡1\nAccount BAC"
        );
        let bad = entry_name(true, uuid::Uuid::nil(), "a & <b>");
        assert_eq!(
            v(Kind::EntryCreated, &bad, "en", None),
            "<b>🟢 CoinCraft</b>\na &amp; &lt;b&gt;"
        );
        let long = v(Kind::Reminder, &"&".repeat(200), "en", U);
        assert!(long.chars().count() <= 4096);
        // Today's rate: the apostrophe is escaped exactly once.
        let fx = v(Kind::FxFailing, "", "en", None);
        assert!(fx.contains("Today&#39;s") && !fx.contains("&amp;"));
    }

    #[test]
    fn entry_parser_failures_fall_back_to_raw_text() {
        let id = uuid::Uuid::nil();
        let es = |inc: bool, t: &str| v(Kind::EntryCreated, &entry_name(inc, id, t), "es", None);
        // An account name holding " · " makes the split ambiguous.
        assert_eq!(
            es(false, "−₡1 · desc · Cta · X"),
            "<b>🔴 CoinCraft</b>\n−₡1 · desc · Cta · X"
        );
        // No sign and no arrow: not a transfer.
        assert_eq!(es(false, "₡5 · Casa"), "<b>🔴 CoinCraft</b>\n₡5 · Casa");
        // The page decides: a "+" amount on the expenses page is not an income.
        assert_eq!(es(false, "+₡5 · Casa"), "<b>🔴 CoinCraft</b>\n+₡5 · Casa");
        assert_eq!(es(true, "solo"), "<b>🟢 CoinCraft</b>\nsolo");
        // A review summary is only the two-part form.
        let r = |t: &str| v(Kind::EntryCreated, &review_name(id, t), "es", None);
        assert_eq!(r("a · b · c"), "<b>🔴 CoinCraft</b>\na · b · c");
        // Empty raw text: no empty second line.
        assert_eq!(es(true, ""), "<b>🟢 CoinCraft</b>");
    }

    #[test]
    fn long_text_keeps_title_and_link() {
        let url = format!("https://app.example/{}", "x".repeat(3000));
        let out = Outgoing {
            text: "Reminder: ".to_owned() + &"<".repeat(150),
            url: Some(url.clone()),
            kind: Kind::Reminder,
            lang: "en".into(),
            page: None,
        };
        let body = visual(&out);
        assert!(body.chars().count() <= 4096);
        assert!(body.starts_with("<b>🔔 CoinCraft reminds you</b>\n"));
        assert!(body.ends_with(&format!("<a href=\"{url}\">Open entries</a>")));
        let detail = body.lines().nth(1).unwrap();
        assert!(
            detail.len().is_multiple_of(4)
                && detail.starts_with("&lt;")
                && detail.ends_with("&lt;")
        );
    }

    #[test]
    fn raw_fallback_keeps_the_link_and_huge_urls_drop_it() {
        let id = uuid::Uuid::nil();
        let name = entry_name(false, id, "−₡12 300 · Auto Mercado · BAC · Ahorros");
        assert_eq!(
            v(Kind::EntryCreated, &name, "es", U),
            format!(
                "<b>🔴 CoinCraft</b>\n−₡12 300 · Auto Mercado · BAC · Ahorros\n{}",
                a(&format!("/expenses?entry={id}"), "Abrir movimiento")
            )
        );
        // 5000-char base URL: the link is dropped, the alert stays valid and short.
        let base = format!("https://app.example/{}", "&".repeat(5000));
        let body = v(Kind::Budget80, "Casa", "es", Some(&base));
        assert_eq!(
            body,
            "<b>⚠️ CoinCraft avisa: presupuesto al 80 %</b>\nCasa se acerca al límite"
        );
    }

    #[test]
    fn oversized_detail_is_trimmed_on_an_entity_boundary() {
        let out = Outgoing {
            text: "Reminder: ".to_owned() + &"&".repeat(2000), // escaped: 10 000 chars
            url: U.map(Into::into),
            kind: Kind::Reminder,
            lang: "en".into(),
            page: None,
        };
        let body = visual(&out);
        let link = a("/", "Open entries").replace("app.example/", "app.example");
        assert!(body.chars().count() <= 4096, "{}", body.chars().count());
        assert!(body.chars().count() > 4000, "detail was cut too early");
        assert!(body.starts_with("<b>🔔 CoinCraft reminds you</b>\n"));
        assert!(body.ends_with(&link));
        assert_eq!(body.matches("<b>").count(), body.matches("</b>").count());
        assert_eq!(body.matches("<a ").count(), body.matches("</a>").count());
        let detail = body.lines().nth(1).unwrap();
        assert!(detail.len().is_multiple_of("&amp;".len()));
        assert!(detail.ends_with("&amp;"));
        assert_eq!(detail.matches('&').count(), detail.matches("&amp;").count());
    }
}
