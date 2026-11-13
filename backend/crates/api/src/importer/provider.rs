//! The services data can be imported from. One today; a second also needs its own URL override and an import-page picker.
use serde::Serialize;

pub struct Provider {
    pub id: &'static str,
    pub name: &'static str,
    /// API base used unless `COINCRAFT_IMPORT_URL` overrides it (mock servers, tests).
    pub base_url: &'static str,
    /// Where the user creates the token, unless `COINCRAFT_IMPORT_HELP_URL` overrides it.
    pub help_url: &'static str,
    /// The sealed per-user secret that holds this provider's token.
    pub secret_kind: &'static str,
}

pub const PROVIDERS: [Provider; 1] = [Provider {
    id: "toshl",
    name: "Toshl Finance",
    base_url: "https://api.toshl.com",
    help_url: "https://developer.toshl.com/docs/",
    secret_kind: "import_token",
}];

#[derive(Serialize, utoipa::ToSchema)]
pub struct ProviderOut {
    id: &'static str,
    name: &'static str,
    help_url: String,
    secret_kind: &'static str,
}

impl Provider {
    pub fn out(&self, help_override: Option<&str>) -> ProviderOut {
        ProviderOut {
            id: self.id,
            name: self.name,
            help_url: help_override.unwrap_or(self.help_url).to_owned(),
            secret_kind: self.secret_kind,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::USER_KINDS;

    #[test]
    fn providers_have_unique_ids_and_user_settable_secrets() {
        let ids: std::collections::HashSet<_> = PROVIDERS.iter().map(|p| p.id).collect();
        assert_eq!(ids.len(), PROVIDERS.len());
        for p in &PROVIDERS {
            assert!(USER_KINDS.contains(&p.secret_kind), "{}", p.id);
            assert!(p.base_url.starts_with("https://") && p.help_url.starts_with("https://"));
        }
    }
}
