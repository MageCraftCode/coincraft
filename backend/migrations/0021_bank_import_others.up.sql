-- Counts of mails from other (unsupported) bank senders, per domain, as of the last dry run.
ALTER TABLE mail_source ADD COLUMN other_senders jsonb NOT NULL DEFAULT '{}';
