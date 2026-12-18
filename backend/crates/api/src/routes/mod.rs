pub mod about;
pub mod accounts;
pub mod admin;
pub mod admin_users;
pub mod attachments;
pub mod audit;
pub mod auth;
pub mod bank_import;
pub mod bank_pattern;
pub mod budgets;
pub mod categories;
pub mod channels;
pub mod entries;
pub mod exports;
pub mod graphs;
pub mod import;
pub mod installments;
pub mod instance;
pub mod llm;
pub mod locations;
pub mod notifications;
mod planned_entries;
pub mod planning;
pub mod purge;
pub mod rules;
pub mod summary;
pub mod totp;
pub mod transfers;

/// `{"ok": true}`: the answer of actions that have nothing else to say.
#[derive(serde::Serialize, utoipa::ToSchema)]
pub struct OkOut {
    pub ok: bool,
}

pub fn ok() -> axum::Json<OkOut> {
    axum::Json(OkOut { ok: true })
}
