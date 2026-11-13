DELETE FROM notification WHERE kind = 'password_reset';
ALTER TABLE notification DROP CONSTRAINT notification_kind_check,
    ADD CONSTRAINT notification_kind_check CHECK (kind IN
        ('reminder','account_below_limit','job_paused','report_ready','fx_failing','recurring_created','budget_80','budget_100','mail_paused'));
DROP TABLE password_reset;
