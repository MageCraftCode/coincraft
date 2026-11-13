ALTER TABLE budget_limit DROP COLUMN carry, DROP COLUMN category_id, DROP COLUMN account_ids;
ALTER TABLE recurrence_rule DROP COLUMN done_through;
DELETE FROM notification WHERE kind IN ('recurring_created','budget_80','budget_100');
ALTER TABLE notification DROP CONSTRAINT notification_kind_check,
    ADD CONSTRAINT notification_kind_check CHECK (kind IN
        ('reminder','account_below_limit','job_paused','report_ready','fx_failing'));
