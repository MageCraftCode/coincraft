DROP FUNCTION pw_mail_sources_to_run();
DROP FUNCTION pw_entry_sig(uuid);
ALTER TABLE entry DROP COLUMN inbound_message_id, DROP COLUMN import_sig;
DROP TABLE bank_rule;
DROP TABLE account_map;
DROP TABLE inbound_message;
DROP TABLE mail_source;
DELETE FROM notification WHERE kind = 'mail_paused';
ALTER TABLE notification DROP CONSTRAINT notification_kind_check,
    ADD CONSTRAINT notification_kind_check CHECK (kind IN
        ('reminder','account_below_limit','job_paused','report_ready','fx_failing','recurring_created','budget_80','budget_100'));
