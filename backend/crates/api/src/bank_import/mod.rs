//! Bank-mail import: a user's mailbox is read through the read-only `bank_mail` reader, every mail is stored, and
//! the movements they describe become entries. Tables are owner-only (migration 0019).
mod importer;
pub(crate) mod link;
pub(crate) mod store;

pub use importer::{
    Fetch, Imap, MAX_SENDER_MAILS, RawMail, RunReport, SenderMail, pause_rejected, release,
    run_source, run_with, tick,
};
pub use store::normalise_merchant;

/// Tests that run a source take turns: each run holds a second connection for its lock, and `#[sqlx::test]` pools
/// share one 20-connection master pool.
#[cfg(test)]
pub(crate) static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
