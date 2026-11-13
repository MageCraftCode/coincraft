//! Email normalization shared by login (lookup) and account creation (validation).
use crate::error::AppError;

/// Trim + lowercase, for lookups. Never rejects: a bad email simply matches no row.
pub fn normalize_email(e: &str) -> String {
    e.trim().to_lowercase()
}

/// Normalized email for storing a new account. ASCII only, so Rust lowercasing equals
/// Postgres `lower()` and the DB CHECK (`email = lower(btrim(email)) AND LIKE '%_@_%'`) holds.
pub fn valid_email(e: &str) -> Result<String, AppError> {
    let e = normalize_email(e);
    let at_inside = e
        .char_indices()
        .any(|(i, c)| c == '@' && i > 0 && i + 1 < e.len());
    if e.len() <= 254 && at_inside && e.bytes().all(|b| b.is_ascii_graphic()) {
        Ok(e)
    } else {
        Err(AppError::Validation("invalid_email"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_and_validates() {
        assert_eq!(
            valid_email("  Ana@Example.COM ").unwrap(),
            "ana@example.com"
        );
        for bad in [
            "",
            "ana",
            "@x.io",
            "ana@",
            "a b@x.io",
            "ana@x.io\n@",
            "Ñandú@x.io",
            "ana@exämple.io",
        ] {
            assert_eq!(
                valid_email(bad),
                Err(AppError::Validation("invalid_email")),
                "{bad:?}"
            );
        }
        assert!(valid_email(&format!("{}@x.io", "a".repeat(250))).is_err());
    }
}
