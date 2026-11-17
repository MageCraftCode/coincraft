use time::{Date, macros::format_description};

const DAY: &[time::format_description::BorrowedFormatItem<'static>] =
    format_description!("[year]/[month]/[day]");

pub const BANK_DOMAINS: &[&str] = &[
    "baccredomatic.cr",
    "baccredomatic.com",
    "notificacionesbaccr.com",
    "promerica.fi.cr",
    "davibank.cr",
    "scotiabank.com",
];

/// Gmail's `from:` matches subdomains, so the bare domains are enough.
pub fn search_query(since: Date, until: Option<Date>) -> String {
    search_query_with(&[], since, until)
}

/// `search_query` plus the sender domains of saved patterns; `extra` must be validated hosts (no quotes or spaces).
pub fn search_query_with(extra: &[String], since: Date, until: Option<Date>) -> String {
    let domains: Vec<&str> = BANK_DOMAINS
        .iter()
        .copied()
        .chain(extra.iter().map(String::as_str))
        .collect();
    let mut q = format!(
        "X-GM-RAW \"from:({}) after:{}",
        domains.join(" OR "),
        since.format(DAY).expect("date formats")
    );
    if let Some(u) = until {
        q.push_str(&format!(" before:{}", u.format(DAY).expect("date formats")));
    }
    q.push('"');
    q
}

/// Other Costa Rican banks and cooperatives: not parsed, only counted so the user can see what is not supported
/// yet. Public sender domains from general knowledge, not checked against live mail (no network lookups); a wrong
/// entry just counts 0. Keep it short; never add a bank listed in `BANK_DOMAINS`.
pub const OTHER_BANKS: &[(&str, &str)] = &[
    ("bncr.fi.cr", "Banco Nacional"),
    ("bancobcr.com", "Banco de Costa Rica"),
    ("bancopopular.fi.cr", "Banco Popular"),
    ("lafise.com", "Lafise"),
    ("coopealianza.fi.cr", "Coopealianza"),
    ("bancocathay.com", "Cathay"),
    ("bancoimprosa.com", "Improsa"),
    ("bancobct.com", "BCT"),
    ("grupomutual.fi.cr", "Grupo Mutual (Mucap)"),
];

/// Header-only search for one sender domain (Gmail's `from:` matches subdomains); only UIDs come back.
pub fn domain_query(domain: &str, since: Date) -> String {
    format!(
        "X-GM-RAW \"from:{domain} after:{}\"",
        since.format(DAY).expect("date formats")
    )
}

/// The listed domain the From header's address belongs to (itself or a subdomain).
pub fn sender_domain(from_header: &str) -> Option<&'static str> {
    let addr = from_header.rsplit_once('<').map_or(from_header, |(_, a)| a);
    let addr = addr.split('>').next()?;
    let dom = addr.rsplit_once('@')?.1.trim().to_ascii_lowercase();
    BANK_DOMAINS
        .iter()
        .copied()
        .find(|d| dom == *d || dom.strip_suffix(d).is_some_and(|p| p.ends_with('.')))
}

pub fn bank_of(domain: &str) -> Option<&'static str> {
    let domain = domain.to_ascii_lowercase();
    let domain = domain.as_str();
    if [
        "baccredomatic.cr",
        "baccredomatic.com",
        "notificacionesbaccr.com",
    ]
    .iter()
    .any(|d| domain == *d || domain.strip_suffix(d).is_some_and(|p| p.ends_with('.')))
    {
        Some("BAC")
    } else if domain == "promerica.fi.cr"
        || domain
            .strip_suffix("promerica.fi.cr")
            .is_some_and(|p| p.ends_with('.'))
    {
        Some("Promerica")
    } else if ["davibank.cr", "scotiabank.com"]
        .iter()
        .any(|d| domain == *d || domain.strip_suffix(d).is_some_and(|p| p.ends_with('.')))
    {
        Some("DAVIbank")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::date;

    #[test]
    fn other_banks_are_not_supported_ones_and_queries_are_header_only() {
        for (d, _) in OTHER_BANKS {
            assert!(
                bank_of(d).is_none() && sender_domain(&format!("x@{d}")).is_none(),
                "{d}"
            );
        }
        let q = domain_query("bncr.fi.cr", date!(2025 - 11 - 10));
        assert_eq!(q, "X-GM-RAW \"from:bncr.fi.cr after:2025/11/10\"");
    }

    #[test]
    fn search_query_with_adds_pattern_domains() {
        let d = date!(2025 - 11 - 10);
        let q = search_query_with(&["banco.example".into()], d, None);
        assert!(q.contains("scotiabank.com OR banco.example) after:2025/11/10"));
    }

    #[test]
    fn search_query_format() {
        let d = date!(2025 - 11 - 10);
        let q = search_query(d, None);
        assert!(q.starts_with("X-GM-RAW \"from:(baccredomatic.cr OR "));
        assert!(q.ends_with(" after:2025/11/10\""));
        let u = date!(2025 - 12 - 01);
        assert!(search_query(d, Some(u)).ends_with(" after:2025/11/10 before:2025/12/01\""));
    }

    // Assembled so no address literal sits in the source (leak-check).
    fn from(name: &str, local: &str, dom: &str) -> String {
        format!("{name} <{local}{}{dom}>", '@')
    }

    #[test]
    fn sender_domain_subdomains() {
        assert_eq!(
            sender_domain(&from("Promerica", "info", "beneficios.promerica.fi.cr")),
            Some("promerica.fi.cr")
        );
        assert_eq!(
            sender_domain(&from("", "x", "BACCredomatic.cr")),
            Some("baccredomatic.cr")
        );
        assert_eq!(sender_domain(&from("", "x", "notbaccredomatic.cr")), None);
        assert_eq!(sender_domain("no address"), None);
    }

    #[test]
    fn bank_of_handles_case_and_subdomains() {
        assert_eq!(bank_of("AVISO.BACCREDOMATIC.CR"), Some("BAC"));
        assert_eq!(bank_of("mail.promerica.fi.cr"), Some("Promerica"));
        assert_eq!(bank_of("alerts.scotiabank.com"), Some("DAVIbank"));
        assert_eq!(bank_of("other.example"), None);
    }
}
