-- In-app notice after the signed-in user changes their login email (no addresses in the text).
ALTER TABLE notification DROP CONSTRAINT notification_kind_check,
    ADD CONSTRAINT notification_kind_check CHECK (kind IN
        ('reminder','account_below_limit','job_paused','report_ready','fx_failing','recurring_created','budget_80','budget_100','mail_paused','password_reset','email_changed'));

-- Old login emails stay hidden from the AI anonymizer: banks keep writing to them.
ALTER TABLE app_user ADD COLUMN former_emails text[] NOT NULL DEFAULT '{}';
