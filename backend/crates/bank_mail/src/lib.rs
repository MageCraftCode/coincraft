//! Read-only IMAP client and bank sender list.
pub mod anonymize;
pub mod capture;
pub mod census;
pub mod imap;
pub mod pair;
pub mod parse;
pub mod pattern;
pub mod rules;
pub mod secret_file;
pub mod senders;
#[cfg(test)]
pub(crate) mod test_server;

pub use capture::{CaptureReport, FlagDiff, capture};
pub use imap::{MailError, Meta, Session, connect_tls};
