DROP FUNCTION pw_entry_watchers(uuid);
DELETE FROM notification WHERE kind = 'entry_created';
ALTER TABLE notification DROP CONSTRAINT notification_kind_check,
    ADD CONSTRAINT notification_kind_check CHECK (kind IN
        ('reminder','account_below_limit','job_paused','report_ready','fx_failing','recurring_created','budget_80','budget_100','mail_paused','password_reset','email_changed'));
ALTER TABLE app_user DROP COLUMN notify_entries;
