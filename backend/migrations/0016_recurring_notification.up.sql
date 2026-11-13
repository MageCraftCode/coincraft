-- The occurrence job's notice ("Se registró Alquiler") and the budget 80 / 100 % notices.
ALTER TABLE notification DROP CONSTRAINT notification_kind_check,
    ADD CONSTRAINT notification_kind_check CHECK (kind IN
        ('reminder','account_below_limit','job_paused','report_ready','fx_failing','recurring_created','budget_80','budget_100'));

-- How far the job has looked: it only creates dates after this, so an occurrence the user deleted
-- is not brought back and a schedule edit does not backfill the past.
ALTER TABLE recurrence_rule ADD COLUMN done_through date;

-- Budget settings are versioned with the limit (spec answer 4): a row holds everything in force from
-- its month on, so a change never rewrites past months. No FK on category_id/account_ids: a stale
-- id in an old version just matches no entries. budget's own columns keep the latest values.
ALTER TABLE budget_limit
    ADD COLUMN carry       boolean NOT NULL DEFAULT false,
    ADD COLUMN category_id uuid    NOT NULL,
    ADD COLUMN account_ids uuid[];
ALTER TABLE budget_limit ALTER COLUMN carry DROP DEFAULT;
