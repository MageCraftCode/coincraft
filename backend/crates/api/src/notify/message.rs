//! Notification text. Built from (kind, name, lang) only: no amount, description or balance
//! may reach a message, push payload, email or Telegram text.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Reminder,
    AccountBelowLimit,
    JobPaused,
    ReportReady,
    FxFailing,
    RecurringCreated,
    Budget80,
    Budget100,
    MailPaused,
    PasswordReset,
    EmailChanged,
    EntryCreated,
    TotpDisabled,
    /// An admin moved accounts to this user (name = how many).
    AccountsReceived,
    /// An admin moved this user's accounts to someone else (name = how many).
    AccountsMoved,
    Test,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Reminder => "reminder",
            Kind::AccountBelowLimit => "account_below_limit",
            Kind::JobPaused => "job_paused",
            Kind::ReportReady => "report_ready",
            Kind::FxFailing => "fx_failing",
            Kind::RecurringCreated => "recurring_created",
            Kind::Budget80 => "budget_80",
            Kind::Budget100 => "budget_100",
            Kind::MailPaused => "mail_paused",
            Kind::PasswordReset => "password_reset",
            Kind::EmailChanged => "email_changed",
            Kind::EntryCreated => "entry_created",
            Kind::TotpDisabled => "totp_disabled",
            Kind::AccountsReceived => "accounts_received",
            Kind::AccountsMoved => "accounts_moved",
            Kind::Test => "test",
        }
    }

    pub fn parse(s: &str) -> Option<Kind> {
        Some(match s {
            "reminder" => Kind::Reminder,
            "account_below_limit" => Kind::AccountBelowLimit,
            "job_paused" => Kind::JobPaused,
            "report_ready" => Kind::ReportReady,
            "fx_failing" => Kind::FxFailing,
            "recurring_created" => Kind::RecurringCreated,
            "budget_80" => Kind::Budget80,
            "budget_100" => Kind::Budget100,
            "mail_paused" => Kind::MailPaused,
            "password_reset" => Kind::PasswordReset,
            "email_changed" => Kind::EmailChanged,
            "entry_created" => Kind::EntryCreated,
            "totp_disabled" => Kind::TotpDisabled,
            "accounts_received" => Kind::AccountsReceived,
            "accounts_moved" => Kind::AccountsMoved,
            "test" => Kind::Test,
            _ => return None,
        })
    }
}

/// Control characters dropped (no CR/LF header injection), bidi overrides too (a RLO in a
/// name would reorder the rendered line), trimmed, at most 100 chars. ZWJ stays for emoji.
fn clean(name: &str) -> String {
    clean_to(name, 100)
}

fn clean_to(name: &str, max: usize) -> String {
    let kept: String = name
        .chars()
        .filter(|c| {
            !c.is_control()
                && !matches!(
                    c,
                    '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
                )
        })
        .collect();
    kept.trim().chars().take(max).collect()
}

/// Spanish or English; any other language code gets English.
fn is_es(lang: &str) -> bool {
    lang == "es"
}

fn job(name: &str, es: bool) -> String {
    match (name, es) {
        ("import", true) => "Importación".into(),
        ("import", false) => "Import".into(),
        ("email", true) => "Correo (SMTP)".into(),
        ("email", false) => "Email (SMTP)".into(),
        ("telegram", _) => "Telegram".into(),
        ("push", _) => "Push".into(),
        _ => name.into(),
    }
}

/// `YYYY-MM` becomes the month name; anything else is shown as the cleaned name.
fn month(name: &str, es: bool) -> String {
    const ES: [&str; 12] = [
        "enero",
        "febrero",
        "marzo",
        "abril",
        "mayo",
        "junio",
        "julio",
        "agosto",
        "septiembre",
        "octubre",
        "noviembre",
        "diciembre",
    ];
    const EN: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    match month_no(name) {
        Some(n) if es => ES[n - 1].into(),
        Some(n) => EN[n - 1].into(),
        None => name.into(),
    }
}

/// `YYYY-MM` with a month 01..=12 gives the month number (1..=12).
fn month_no(name: &str) -> Option<usize> {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    name.split_once('-').and_then(|(y, m)| {
        (y.len() == 4 && digits(y) && m.len() == 2 && digits(m))
            .then(|| m.parse::<usize>().ok())
            .flatten()
            .filter(|n| (1..=12).contains(n))
    })
}

pub fn render(kind: Kind, name: &str, lang: &str) -> String {
    let es = is_es(lang);
    let n = clean(name);
    match kind {
        Kind::Reminder => {
            let shown = match (n.is_empty(), es) {
                (true, true) => "Sin categoría",
                (true, false) => "No category",
                _ => n.as_str(),
            };
            let label = if es { "Recordatorio" } else { "Reminder" };
            format!("{label}: {shown}")
        }
        Kind::AccountBelowLimit if es => format!("Cuenta bajo su límite: {n}"),
        Kind::AccountBelowLimit => format!("Account below its limit: {n}"),
        Kind::JobPaused => {
            let j = job(&n, es);
            if es {
                format!("{j} en pausa: credencial rechazada")
            } else {
                format!("{j} paused: credential rejected")
            }
        }
        Kind::ReportReady => {
            let m = month(&n, es);
            if es {
                format!("Tu informe de {m} está listo")
            } else {
                format!("Your {m} report is ready")
            }
        }
        Kind::FxFailing if es => "No se pudo obtener el tipo de cambio de hoy".into(),
        Kind::FxFailing => "Today's exchange rate could not be fetched".into(),
        Kind::RecurringCreated => match (n.is_empty(), es) {
            (true, true) => "Se registró un movimiento recurrente".into(),
            (true, false) => "A recurring entry was recorded".into(),
            (false, true) => format!("Se registró {n}"),
            (false, false) => format!("Recorded {n}"),
        },
        Kind::Budget80 if es => format!("{n} llegó al 80 % del presupuesto"),
        Kind::Budget80 => format!("{n} reached 80% of its budget"),
        Kind::Budget100 if es => format!("{n} llegó al 100 % del presupuesto"),
        Kind::Budget100 => format!("{n} reached 100% of its budget"),
        Kind::MailPaused if es => "La lectura de correo se pausó".into(),
        Kind::MailPaused => "Mail reading was paused".into(),
        Kind::PasswordReset if es => "Se restableció tu contraseña".into(),
        Kind::PasswordReset => "Your password was reset".into(),
        Kind::EmailChanged if es => "Se cambió el correo de tu cuenta".into(),
        Kind::EmailChanged => "Your account email was changed".into(),
        Kind::TotpDisabled if es => {
            "La verificación en dos pasos fue desactivada por el administrador del servidor".into()
        }
        Kind::TotpDisabled => {
            "Two-step verification was turned off by the server administrator".into()
        }
        Kind::AccountsReceived if es && n == "1" => "Se te transfirió 1 cuenta".into(),
        Kind::AccountsReceived if es => format!("Se te transfirieron {n} cuentas"),
        Kind::AccountsReceived if n == "1" => "1 account was transferred to you".into(),
        Kind::AccountsReceived => format!("{n} accounts were transferred to you"),
        Kind::AccountsMoved if es && n == "1" => "1 de tus cuentas pasó a otra persona".into(),
        Kind::AccountsMoved if es => format!("{n} de tus cuentas pasaron a otra persona"),
        Kind::AccountsMoved if n == "1" => "1 of your accounts was moved to another person".into(),
        Kind::AccountsMoved => format!("{n} of your accounts were moved to another person"),
        Kind::EntryCreated => entry_split(name)
            .map(|(_, _, t)| clean_to(t, ENTRY_TEXT_MAX))
            .unwrap_or_default(),
        Kind::Test if es => "Prueba de CoinCraft: este canal funciona".into(),
        Kind::Test => "CoinCraft test: this channel works".into(),
    }
}

/// In-app path for the notification's link. No ids. The cleaned name is only used when it is
/// a valid `YYYY-MM` (so no encoding is needed); unknown jobs and other names get no link.
pub fn path(kind: Kind, name: &str) -> Option<String> {
    let n = clean(name);
    match kind {
        Kind::Reminder => Some("/expenses".into()),
        Kind::AccountBelowLimit => Some("/settings?tab=accounts".into()),
        Kind::JobPaused => match n.as_str() {
            "import" => Some("/import".into()),
            "email" | "telegram" | "push" => Some("/settings?tab=notifications".into()),
            _ => None,
        },
        Kind::ReportReady => month_no(&n).map(|_| format!("/?month={n}")),
        Kind::FxFailing => Some("/settings?tab=admin".into()),
        Kind::RecurringCreated => Some("/expenses".into()),
        Kind::Budget80 | Kind::Budget100 => Some("/budgets".into()),
        Kind::MailPaused => Some("/settings?tab=bank-import".into()),
        Kind::PasswordReset => Some("/settings?tab=security".into()),
        Kind::EmailChanged => Some("/settings?tab=profile".into()),
        Kind::TotpDisabled => Some("/settings?tab=security".into()),
        Kind::AccountsReceived | Kind::AccountsMoved => Some("/settings?tab=accounts".into()),
        Kind::EntryCreated => entry_split(name).map(|(page, id, _)| match page {
            "review" => "/review".to_owned(),
            _ => format!("/{page}?entry={id}"),
        }),
        Kind::Test => None,
    }
}

/// notification.name is capped at 200 chars; the 46-char "<page>/<uuid>\u{1f}" prefix leaves 150.
pub const ENTRY_TEXT_MAX: usize = 150;

const SEP: char = '\u{1f}';

/// `name` of an `entry_created` notification: "<page>/<entry id>\u{1f}<text>". The text already holds the
/// amount, in the recipient's language, so this is the one kind whose name carries one.
pub fn entry_name(income: bool, id: uuid::Uuid, text: &str) -> String {
    let page = if income { "incomes" } else { "expenses" };
    format!("{page}/{id}{SEP}{text}")
}

/// A summary of imported entries: its link is the Revisión queue.
pub fn review_name(id: uuid::Uuid, text: &str) -> String {
    format!("review/{id}{SEP}{text}")
}

fn entry_split(name: &str) -> Option<(&str, uuid::Uuid, &str)> {
    let (head, text) = name.split_once(SEP)?;
    let (page, id) = head.split_once('/')?;
    matches!(page, "expenses" | "incomes" | "review").then_some(())?;
    Some((page, id.parse().ok()?, text))
}

pub struct Outgoing {
    pub text: String,
    pub url: Option<String>,
    /// Read by the email channel (HTML template, language) and Telegram (HTML layout, language).
    pub kind: Kind,
    pub lang: String,
    /// `entry_created` only: the page from the notification name (expenses/incomes/review).
    pub page: Option<&'static str>,
}

/// The one value channels send: the text, plus a link only when a public base URL is set.
pub fn outgoing(kind: Kind, name: &str, lang: &str, public_url: Option<&str>) -> Outgoing {
    let url = match (public_url, path(kind, name)) {
        (Some(base), Some(p)) => Some(format!("{base}{p}")),
        _ => None,
    };
    Outgoing {
        text: render(kind, name, lang),
        url,
        kind,
        lang: lang.into(),
        page: entry_split(name).map(|(p, ..)| match p {
            "incomes" => "incomes",
            "review" => "review",
            _ => "expenses",
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates_exact() {
        assert_eq!(
            render(Kind::Reminder, "Electricidad", "es"),
            "Recordatorio: Electricidad"
        );
        assert_eq!(render(Kind::Reminder, "", "en"), "Reminder: No category");
        assert_eq!(
            render(Kind::Reminder, "", "es"),
            "Recordatorio: Sin categoría"
        );
        assert_eq!(render(Kind::Reminder, "Food", "en"), "Reminder: Food");
        assert_eq!(
            render(Kind::AccountBelowLimit, "BAC", "es"),
            "Cuenta bajo su límite: BAC"
        );
        assert_eq!(
            render(Kind::AccountBelowLimit, "BAC", "en"),
            "Account below its limit: BAC"
        );
        assert_eq!(
            render(Kind::JobPaused, "import", "es"),
            "Importación en pausa: credencial rechazada"
        );
        assert_eq!(
            render(Kind::JobPaused, "import", "en"),
            "Import paused: credential rejected"
        );
        assert_eq!(
            render(Kind::JobPaused, "email", "es"),
            "Correo (SMTP) en pausa: credencial rechazada"
        );
        assert_eq!(
            render(Kind::JobPaused, "email", "en"),
            "Email (SMTP) paused: credential rejected"
        );
        assert_eq!(
            render(Kind::JobPaused, "telegram", "es"),
            "Telegram en pausa: credencial rechazada"
        );
        assert_eq!(
            render(Kind::JobPaused, "push", "en"),
            "Push paused: credential rejected"
        );
        assert_eq!(
            render(Kind::JobPaused, "other", "en"),
            "other paused: credential rejected"
        );
        assert_eq!(
            render(Kind::ReportReady, "2026-10", "es"),
            "Tu informe de octubre está listo"
        );
        assert_eq!(
            render(Kind::ReportReady, "2026-10", "en"),
            "Your October report is ready"
        );
        assert_eq!(
            render(Kind::ReportReady, "2026-01", "es"),
            "Tu informe de enero está listo"
        );
        assert_eq!(
            render(Kind::ReportReady, "2026-12", "en"),
            "Your December report is ready"
        );
        assert_eq!(
            render(Kind::ReportReady, "2026-13", "en"),
            "Your 2026-13 report is ready"
        );
        assert_eq!(
            render(Kind::FxFailing, "ignored", "es"),
            "No se pudo obtener el tipo de cambio de hoy"
        );
        assert_eq!(
            render(Kind::FxFailing, "", "en"),
            "Today's exchange rate could not be fetched"
        );
        assert_eq!(
            render(Kind::Test, "ignored", "es"),
            "Prueba de CoinCraft: este canal funciona"
        );
        assert_eq!(
            render(Kind::Test, "", "en"),
            "CoinCraft test: this channel works"
        );
        assert_eq!(
            render(Kind::Test, "", "pt"),
            "CoinCraft test: this channel works"
        );
    }

    #[test]
    fn kind_round_trips() {
        for k in [
            Kind::Reminder,
            Kind::AccountBelowLimit,
            Kind::JobPaused,
            Kind::ReportReady,
            Kind::FxFailing,
            Kind::RecurringCreated,
            Kind::MailPaused,
            Kind::PasswordReset,
            Kind::EmailChanged,
            Kind::EntryCreated,
            Kind::TotpDisabled,
            Kind::AccountsReceived,
            Kind::AccountsMoved,
            Kind::Test,
        ] {
            assert_eq!(Kind::parse(k.as_str()), Some(k));
        }
        assert_eq!(
            Kind::parse("account_below_limit"),
            Some(Kind::AccountBelowLimit)
        );
        assert_eq!(Kind::parse("expense"), None);
    }

    /// Char-scan equivalents of `[₡$]\s?\d` and `\d[.,]\d{2}\b`.
    fn has_amount(s: &str) -> bool {
        let c: Vec<char> = s.chars().collect();
        let dig = |i: usize| c.get(i).is_some_and(|x| x.is_ascii_digit());
        let word = |i: usize| c.get(i).is_some_and(|x| x.is_alphanumeric() || *x == '_');
        (0..c.len()).any(|i| {
            let currency = (c[i] == '₡' || c[i] == '$')
                && (dig(i + 1) || (c.get(i + 1).is_some_and(|x| x.is_whitespace()) && dig(i + 2)));
            let decimal = dig(i)
                && c.get(i + 1).is_some_and(|x| *x == '.' || *x == ',')
                && dig(i + 2)
                && dig(i + 3)
                && !word(i + 4);
            currency || decimal
        })
    }

    /// The template filled with the cleaned name, written out literally per kind.
    fn expected(kind: Kind, name: &str, lang: &str) -> String {
        let es = lang == "es";
        match kind {
            Kind::Reminder => match (name.is_empty(), es) {
                (true, true) => "Recordatorio: Sin categoría".into(),
                (true, false) => "Reminder: No category".into(),
                (false, true) => format!("Recordatorio: {name}"),
                (false, false) => format!("Reminder: {name}"),
            },
            Kind::AccountBelowLimit if es => format!("Cuenta bajo su límite: {name}"),
            Kind::AccountBelowLimit => format!("Account below its limit: {name}"),
            Kind::JobPaused => {
                let job = match (name, es) {
                    ("import", true) => "Importación",
                    ("import", false) => "Import",
                    ("email", true) => "Correo (SMTP)",
                    ("email", false) => "Email (SMTP)",
                    ("telegram", _) => "Telegram",
                    ("push", _) => "Push",
                    _ => name,
                };
                if es {
                    format!("{job} en pausa: credencial rechazada")
                } else {
                    format!("{job} paused: credential rejected")
                }
            }
            Kind::ReportReady => match (name, es) {
                ("2026-10", true) => "Tu informe de octubre está listo".into(),
                ("2026-10", false) => "Your October report is ready".into(),
                (_, true) => format!("Tu informe de {name} está listo"),
                (_, false) => format!("Your {name} report is ready"),
            },
            Kind::FxFailing if es => "No se pudo obtener el tipo de cambio de hoy".into(),
            Kind::FxFailing => "Today's exchange rate could not be fetched".into(),
            Kind::RecurringCreated => match (name.is_empty(), es) {
                (true, true) => "Se registró un movimiento recurrente".into(),
                (true, false) => "A recurring entry was recorded".into(),
                (false, true) => format!("Se registró {name}"),
                (false, false) => format!("Recorded {name}"),
            },
            Kind::Budget80 if es => format!("{name} llegó al 80 % del presupuesto"),
            Kind::Budget80 => format!("{name} reached 80% of its budget"),
            Kind::Budget100 if es => format!("{name} llegó al 100 % del presupuesto"),
            Kind::Budget100 => format!("{name} reached 100% of its budget"),
            Kind::MailPaused if es => "La lectura de correo se pausó".into(),
            Kind::MailPaused => "Mail reading was paused".into(),
            Kind::PasswordReset if es => "Se restableció tu contraseña".into(),
            Kind::PasswordReset => "Your password was reset".into(),
            Kind::EmailChanged if es => "Se cambió el correo de tu cuenta".into(),
            Kind::EmailChanged => "Your account email was changed".into(),
            Kind::TotpDisabled if es => {
                "La verificación en dos pasos fue desactivada por el administrador del servidor"
                    .into()
            }
            Kind::TotpDisabled => {
                "Two-step verification was turned off by the server administrator".into()
            }
            Kind::AccountsReceived if es && name == "1" => "Se te transfirió 1 cuenta".into(),
            Kind::AccountsReceived if es => format!("Se te transfirieron {name} cuentas"),
            Kind::AccountsReceived if name == "1" => "1 account was transferred to you".into(),
            Kind::AccountsReceived => format!("{name} accounts were transferred to you"),
            Kind::AccountsMoved if es && name == "1" => {
                "1 de tus cuentas pasó a otra persona".into()
            }
            Kind::AccountsMoved if es => format!("{name} de tus cuentas pasaron a otra persona"),
            Kind::AccountsMoved if name == "1" => {
                "1 of your accounts was moved to another person".into()
            }
            Kind::AccountsMoved => format!("{name} of your accounts were moved to another person"),
            Kind::EntryCreated => name.into(),
            Kind::Test if es => "Prueba de CoinCraft: este canal funciona".into(),
            Kind::Test => "CoinCraft test: this channel works".into(),
        }
    }

    #[test]
    fn no_amount_in_any_message() {
        let ledger = ["1000.00", "-1500.5000", "-200000", "₡12 450,00", "$15,99"];
        let names = ["Tarjeta 4521", "Electricidad", "2026-10", "import", ""];
        let kinds = [
            Kind::Reminder,
            Kind::AccountBelowLimit,
            Kind::JobPaused,
            Kind::ReportReady,
            Kind::FxFailing,
            Kind::RecurringCreated,
            Kind::Budget80,
            Kind::Budget100,
            Kind::MailPaused,
            Kind::PasswordReset,
            Kind::EmailChanged,
            Kind::TotpDisabled,
            Kind::AccountsReceived,
            Kind::AccountsMoved,
            Kind::Test,
        ];
        for kind in kinds {
            for lang in ["es", "en", "pt"] {
                for name in names {
                    let out = render(kind, name, lang);
                    for v in ledger {
                        assert!(
                            !out.contains(v),
                            "{kind:?}/{lang}/{name:?}: {out:?} has {v}"
                        );
                    }
                    assert!(
                        !has_amount(&out),
                        "{kind:?}/{lang}/{name:?}: amount in {out:?}"
                    );
                    assert_eq!(out, expected(kind, name, lang), "{kind:?}/{lang}/{name:?}");
                }
            }
        }
    }

    #[test]
    fn entry_created_text_and_link() {
        let id = uuid::Uuid::nil();
        let n = entry_name(false, id, "−₡12 300 · Auto Mercado · BAC");
        assert_eq!(
            render(Kind::EntryCreated, &n, "es"),
            "−₡12 300 · Auto Mercado · BAC"
        );
        assert_eq!(
            path(Kind::EntryCreated, &n).as_deref(),
            Some("/expenses?entry=00000000-0000-0000-0000-000000000000")
        );
        let o = outgoing(
            Kind::EntryCreated,
            &entry_name(true, id, "x"),
            "en",
            Some("https://w.example.lan"),
        );
        assert_eq!(
            o.url.as_deref(),
            Some("https://w.example.lan/incomes?entry=00000000-0000-0000-0000-000000000000")
        );
        // a name that is not ours renders nothing and links nowhere
        assert_eq!(render(Kind::EntryCreated, "x", "es"), "");
        assert_eq!(path(Kind::EntryCreated, "evil/..\u{1f}x"), None);
    }

    #[test]
    fn name_is_cleaned() {
        assert_eq!(
            render(Kind::Reminder, "Luz\r\nBcc: x@y", "es"),
            "Recordatorio: LuzBcc: x@y"
        );
        assert_eq!(render(Kind::Reminder, "  Luz  ", "es"), "Recordatorio: Luz");
        assert_eq!(
            render(Kind::Reminder, "<b>x</b>", "es"),
            "Recordatorio: <b>x</b>"
        );
        assert_eq!(
            render(Kind::Reminder, "Luz\u{202E}abc", "es"),
            "Recordatorio: Luzabc"
        );
        assert_eq!(
            render(Kind::Reminder, "a\u{200D}b", "en"),
            "Reminder: a\u{200D}b"
        );
        let long = "a".repeat(500);
        let out = render(Kind::Reminder, &long, "en");
        assert_eq!(out, format!("Reminder: {}", "a".repeat(100)));
    }

    #[test]
    fn outgoing_link() {
        let test = outgoing(Kind::Test, "", "en", None);
        assert!(test.text.contains("CoinCraft"));
        assert!(!test.text.contains("p-wallet"));
        let o = outgoing(
            Kind::ReportReady,
            "2026-10",
            "es",
            Some("https://app.example.lan"),
        );
        assert_eq!(
            o.url.as_deref(),
            Some("https://app.example.lan/?month=2026-10")
        );
        assert_eq!(o.text, "Tu informe de octubre está listo");
        assert_eq!(outgoing(Kind::ReportReady, "2026-10", "es", None).url, None);
        assert_eq!(
            outgoing(Kind::Test, "", "en", Some("https://app.example.lan")).url,
            None
        );
        assert_eq!(
            outgoing(
                Kind::JobPaused,
                "import",
                "en",
                Some("https://app.example.lan")
            )
            .url
            .as_deref(),
            Some("https://app.example.lan/import")
        );
        assert_eq!(
            outgoing(Kind::Reminder, "Luz", "en", Some("https://app.example.lan"))
                .url
                .as_deref(),
            Some("https://app.example.lan/expenses")
        );
        assert_eq!(path(Kind::JobPaused, "unknown"), None);
        assert_eq!(
            path(Kind::JobPaused, "email").as_deref(),
            Some("/settings?tab=notifications")
        );
        assert_eq!(path(Kind::ReportReady, "2026-10&x=1#y"), None);
        assert_eq!(path(Kind::ReportReady, "2026-13"), None);
        assert_eq!(
            path(Kind::ReportReady, "2026-10").as_deref(),
            Some("/?month=2026-10")
        );
    }
}
